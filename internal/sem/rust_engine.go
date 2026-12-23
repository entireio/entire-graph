package sem

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sync/atomic"
)

// Only release builds carry an embedded copy for single-file plugin installers.
var releaseCompanion func() (string, error)
var releaseDigest []byte

// Release cache keys identify the exact bytes the host will run. Neither
// status-line probes nor cache hits need to extract or read the executable.
// An explicit override still uses its actual contents and file identity.
func pinnedCompanionDigest() []byte {
	if releaseDigest != nil && os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		switch os.Getenv("ENTIRE_GRAPH_ENGINE") {
		case "", "rust":
			return releaseDigest
		}
	}
	return nil
}

func companionSibling() (string, error) {
	self, err := os.Executable()
	if err != nil {
		return "", err
	}
	// On macOS os.Executable can name the Entire launcher symlink.
	self, err = filepath.EvalSymlinks(self)
	if err != nil {
		return "", err
	}
	name := "standalone-graph"
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	return filepath.Join(filepath.Dir(self), name), nil
}

// Keep one validation result for file classification and ranking. Checking
// capabilities refreshes it, and worker launches always validate independently.
type templateSelection struct {
	engine  string
	binary  string
	enabled bool
}

var templateEngine atomic.Pointer[templateSelection]

func rustTemplatesEnabled() bool {
	if selected := templateEngine.Load(); selected != nil &&
		selected.engine == os.Getenv("ENTIRE_GRAPH_ENGINE") &&
		selected.binary == os.Getenv("ENTIRE_GRAPH_RUST_BINARY") {
		return selected.enabled
	}
	return RustEngineEnabled()
}

// RustEngineEnabled reports whether Rust is available for file routing.
// Release metadata is sufficient until an operation needs the worker.
func RustEngineEnabled() bool {
	if pinnedCompanionDigest() != nil {
		return true
	}
	engine := os.Getenv("ENTIRE_GRAPH_ENGINE")
	binary := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	path, err := rustEnginePath()
	enabled := err == nil && path != ""
	templateEngine.Store(&templateSelection{engine: engine, binary: binary, enabled: enabled})
	return enabled
}

// Only the Rust companion analyzes these templates. The Go registry keeps
// Razor and Blade at inventory tier and does not recognize Liquid or cshtml.
var rustTemplateExtensions = map[string]string{
	".razor": "Razor", ".cshtml": "Razor", ".blade.php": "Blade", ".liquid": "Liquid",
}

func rustTemplateLanguage(language string) bool {
	return language == "Razor" || language == "Blade" || language == "Liquid"
}

// rustEnginePath is the single engine selector for snapshots, caches and diffs.
// Do not look up a companion on PATH or in the repository being analyzed.
func rustEnginePath() (string, error) {
	switch engine := os.Getenv("ENTIRE_GRAPH_ENGINE"); engine {
	case "go":
		return "", nil
	case "", "rust":
	default:
		return "", fmt.Errorf("unknown ENTIRE_GRAPH_ENGINE %q (want go or rust)", engine)
	}
	path := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if path == "" {
		var err error
		if releaseCompanion != nil {
			path, err = releaseCompanion()
		} else {
			path, err = companionSibling()
		}
		if err != nil {
			return "", fmt.Errorf("Rust graph engine: %w", err)
		}
	}
	if !filepath.IsAbs(path) {
		return "", fmt.Errorf("ENTIRE_GRAPH_RUST_BINARY must be an absolute path")
	}
	st, err := os.Stat(path)
	if err != nil {
		return "", fmt.Errorf("Rust graph engine: %w", err)
	}
	if !st.Mode().IsRegular() || (runtime.GOOS != "windows" && st.Mode().Perm()&0111 == 0) {
		return "", fmt.Errorf("Rust graph engine %q is not executable", path)
	}
	return path, nil
}

// rustCommand is the only launcher for the absolute executable selected by
// rustEnginePath. Both modes are stdin-only. Do not pass repository paths,
// user-supplied arguments, Git configuration, or credentials to a worker.
func rustCommand(ctx context.Context, binary string, changes bool) *exec.Cmd {
	mode := "--provider-v2"
	if changes {
		mode = "--parse-v2"
	}
	cmd := exec.CommandContext(ctx, binary, mode)
	cmd.Env = []string{"GIT_NO_LAZY_FETCH=1", "GIT_ALLOW_PROTOCOL=", "GIT_TERMINAL_PROMPT=0"}
	return cmd
}
