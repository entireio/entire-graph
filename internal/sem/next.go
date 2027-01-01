package sem

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/identity"
)

const nextEnv = "ENTIRE_GRAPH_NEXT"

// Add a family only after it passes both parity and the per-repository gates.
const defaultNextFamilies = ""

// Treat invalid selections as uncached too. A cached result must never mask
// a routing error or substitute for running the selected backend.
func nextRequested() bool {
	route, err := nextRoute()
	return err != nil || route != ""
}

func nextRoute() (string, error) {
	return selectNextRoute(os.Getenv(nextEnv), defaultNextFamilies)
}

func selectNextRoute(raw, defaults string) (string, error) {
	// An explicit selection replaces the defaults. Keep the Go rollback
	// independent of the Rust rollout, but reject explicit Rust routes there.
	if strings.TrimSpace(raw) == "" && RustEngineEnabled() {
		raw = defaults
	}
	route, err := identity.FamilyRoute(raw)
	if err != nil {
		return "", fmt.Errorf("%s: %w", nextEnv, err)
	}
	if route != "" && !RustEngineEnabled() {
		return "", fmt.Errorf("%s requires the Rust graph engine", nextEnv)
	}
	return route, nil
}

// FamilyEngines reports the effective selection used by the index and
// companion. A mixed request uses compatibility binding for old families.
func FamilyEngines() (map[string]string, error) {
	route, err := nextRoute()
	if err != nil {
		return nil, err
	}
	names, err := identity.FamilyNames()
	if err != nil {
		return nil, err
	}
	fallback := "old"
	if !RustEngineEnabled() {
		fallback = "go"
	}
	engines := make(map[string]string, len(names))
	for _, name := range names {
		engines[name] = fallback
		if route == "all" {
			engines[name] = "next"
		}
	}
	if route != "" && route != "all" {
		for name := range strings.SplitSeq(route, ",") {
			engines[name] = "next"
		}
	}
	return engines, nil
}

// Explicit indexes remain available to store/context, but in their own
// namespace per selected set. The stable route writes no additional bytes.
func writeNextRoute(writer io.Writer) error {
	route, err := nextRoute()
	if err != nil {
		return err
	}
	if route != "" {
		writeCacheKeyString(writer, "rust-next-families-v1", route)
	}
	return nil
}

// Resolve and validate the selection synchronously, before any repository work.
func selectedRustEngine() (path string, routed bool, err error) {
	route, err := nextRoute()
	if err != nil {
		return "", false, err
	}
	path, err = rustEnginePath()
	return path, route != "", err
}

func routedRustEnginePath(ctx context.Context) (string, error) {
	path, routed, err := selectedRustEngine()
	if err == nil && routed {
		if err := verifyFamilyRegistry(ctx, path); err != nil {
			return "", err
		}
	}
	return path, err
}

// An older standalone binary would silently ignore the environment switch.
// Require the same compiled registry before exchanging source or publishing
// records. Cache key derivation alone must never start a subprocess.
func verifyFamilyRegistry(ctx context.Context, path string) error {
	ctx, cancel := commandlimit.Bound(ctx, path, rustEngineProbeTimeout)
	defer cancel()
	var output bytes.Buffer
	cmd := rustCommand(ctx, path, "--next-families-v1")
	cmd.Raw.Stdout = &probeBuffer{buffer: &output}
	cmd.Raw.WaitDelay = time.Second
	if err := cmd.Run(); err != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return fmt.Errorf("%s: cannot read family registry from %q: %w", nextEnv, path, err)
	}
	if output.String() != identity.FamilyManifest() {
		return fmt.Errorf("%s: family registry in %q differs from the host", nextEnv, path)
	}
	return nil
}

// A view can contain a bundled stylesheet without itself being minified.
// Keep this host check aligned with the Blade backend. The normal source
// byte limit has already been applied before calling this function.
func nextBladeStyleOnly(forRust bool, language, source string) bool {
	if !forRust || language != "Blade" {
		return false
	}
	route, err := nextRoute()
	if err != nil || (route != "all" && !strings.Contains(","+route+",", ",php,")) {
		return false
	}
	inStyle, found := false, false
	for raw := range strings.SplitSeq(source, "\n") {
		line := strings.Trim(raw, " \t\r")
		if len(raw) > maxMinifiedLineLen {
			if !inStyle || strings.Contains(line, "<") {
				return false
			}
			found = true
		}
		switch line {
		case "<style>":
			if inStyle {
				return false
			}
			inStyle = true
		case "</style>":
			if !inStyle {
				return false
			}
			inStyle = false
		default:
			if inStyle && strings.Contains(line, "<") {
				return false
			}
		}
	}
	return found && !inStyle
}
