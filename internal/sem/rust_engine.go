package sem

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"sync"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/membudget"
)

// UnsupportedEncodingCode is the companion's partial failure for a source file
// whose byte-order mark declares UTF-16 or UTF-32 but whose bytes are not
// valid in it. The file record stays; its symbols do not.
const UnsupportedEncodingCode = "E_UNSUPPORTED_ENCODING"

// UndecodedSourceCode is the companion's warning for a source file that is
// neither UTF-8 nor an encoding it decodes, and has no byte-order mark
// (Shift-JIS, GBK, a stray byte). The file is parsed as it is: its ASCII
// identifiers survive, other text may not.
const UndecodedSourceCode = "W_UNDECODED_SOURCE"

// Only release builds carry an embedded copy for single-file plugin installers.
var releaseCompanion func() (string, error)
var releaseDigest []byte

// pinnedCompanionDigest is the digest of the companion a release host bundles,
// when that companion is the one that runs. A release stamped with a release
// version keys its caches on the engine's name instead (releaseEngine); a
// development-stamped one keys on this digest. Neither status-line probes nor
// cache hits need to extract or read the executable. An explicit override
// still uses its actual contents and file identity.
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

// Keep filename routing and capabilities independent of locating or
// extracting a binary. Only execution needs to resolve the companion.
func selectedGraphEngine() string {
	if engine := os.Getenv("ENTIRE_GRAPH_ENGINE"); engine != "" {
		return engine
	}
	return "rust"
}

// RustEngineEnabled reports the selected engine for routing and capabilities.
// Binary validation belongs to execution and cache identity checks.
func RustEngineEnabled() bool {
	return selectedGraphEngine() == "rust"
}

// Each scan reuses the selected engine for all routing decisions.
type languageRouter func() bool

func newLanguageRouter() languageRouter { return sync.OnceValue(RustEngineEnabled) }

func (r languageRouter) supports(path string) bool {
	_, ok := languageForPathWithEngine(path, r)
	return ok
}

// The Rust companion may decline ambiguous extensions after inspecting the source.
func rustMayDeclineSource(path, language string) bool {
	return (language == "Apex" && strings.EqualFold(filepath.Ext(path), ".cls")) ||
		pascalInclude(path, language) ||
		sharedScriptExtension(path, language)
}

func pascalInclude(path, language string) bool {
	return language == "Pascal" && strings.EqualFold(filepath.Ext(path), ".inc")
}

// Shared script suffixes also require markers on oversized or skipped inputs.
func sharedScriptExtension(path, language string) bool {
	if language != "Common Lisp" && language != "Robot Framework" && language != "VHDL" {
		return false
	}
	ext := strings.ToLower(filepath.Ext(path))
	return (ext == ".cl" || ext == ".resource" || ext == ".vhd") && rustLanguageExtensions[ext].language == language
}

// binarySniffLimit bounds the NUL-byte check, as Git's own binary detection does.
const binarySniffLimit = 8000

// Keep the shared-extension markers aligned with fallback::scripts::unclassified.
// Snapshot workers also use these for files too large to send to the companion.
var robotSection = regexp.MustCompile(`(?im)^[ \t]*\|?[ \t]*\*{3,}[ \t]*(settings?|variables?|keywords?|comments?|test cases?|tasks?)[ \t]*\*{3,}[ \t]*(\||#|\r?$)`)

func scriptContentMatches(path, language, content string) bool {
	if !sharedScriptExtension(path, language) {
		return true
	}
	if language == "VHDL" {
		// A Virtual Hard Disk image shares .vhd; source text holds no NUL byte.
		return !strings.Contains(content[:min(len(content), binarySniffLimit)], "\x00")
	}
	content = strings.TrimLeft(content, "\ufeff")
	if language == "Robot Framework" {
		return robotSection.MatchString(content)
	}
	for line := range strings.Lines(content) {
		line = strings.TrimSpace(line)
		if line != "" && !strings.HasPrefix(line, ";") {
			return strings.HasPrefix(line, "(") || strings.HasPrefix(line, "#|") || strings.HasPrefix(line, "#+") || strings.HasPrefix(line, "#-")
		}
	}
	return false
}

// A bounded read ending in a comment may have stopped within a license
// header. Keep the oversized-file diagnostic unless the available source
// is sufficient to rule out the language.
func scriptPrefixMatches(path, language, prefix string, size int64) bool {
	if scriptContentMatches(path, language, prefix) {
		return true
	}
	if int64(len(prefix)) >= size || language == "VHDL" {
		return false
	}
	comment := ";"
	if language == "Robot Framework" {
		comment = "#"
	}
	for line := range strings.Lines(strings.TrimLeft(prefix, "\ufeff")) {
		line = strings.TrimSpace(line)
		if line != "" && !strings.HasPrefix(line, comment) {
			return false
		}
	}
	return true
}

// rustEnginePath is the single engine selector for snapshots, caches and diffs.
// Do not look up a companion on PATH or in the repository being analyzed.
func rustEnginePath() (string, error) {
	switch engine := selectedGraphEngine(); engine {
	case "go":
		return "", nil
	case "rust":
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

// The companion's stdin-only modes.
const (
	rustProviderMode = "--provider-v2"
	rustParseMode    = "--parse-v2"
	rustMVerdictMode = "--m-verdict-v1"
)

// rustCommand is the only launcher for the absolute executable selected by
// rustEnginePath. Every mode is stdin-only. Do not pass repository paths,
// user-supplied arguments, Git configuration, or credentials to a worker.
func rustCommand(ctx context.Context, binary, mode string) *rustCmd {
	cmd := exec.CommandContext(ctx, binary, mode)
	gitutil.HideConsoleWindow(cmd)
	cmd.Env = []string{"GIT_NO_LAZY_FETCH=1", "GIT_ALLOW_PROTOCOL=", "GIT_TERMINAL_PROMPT=0"}
	return &rustCmd{Cmd: cmd, ctx: ctx}
}

// Keep registration paired with the actual lifetime of each worker, including
// early exits where the host kills and waits for a failed exchange.
type rustCmd struct {
	*exec.Cmd
	ctx     context.Context
	untrack func()
}

func (c *rustCmd) Start() error {
	if err := c.Cmd.Start(); err != nil {
		return err
	}
	c.untrack = membudget.Track(c.ctx, c.Process.Pid)
	return nil
}

func (c *rustCmd) Wait() error {
	err := c.Cmd.Wait()
	if c.untrack != nil {
		c.untrack()
		c.untrack = nil
	}
	return err
}

func (c *rustCmd) Run() error {
	if err := c.Start(); err != nil {
		return err
	}
	return c.Wait()
}
