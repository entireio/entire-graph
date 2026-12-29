package sem

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"time"

	"github.com/entireio/entire-graph/internal/identity"
)

const nextEnv = "ENTIRE_GRAPH_NEXT"

// Treat invalid selections as uncached too. A cached result must never mask
// a routing error or substitute for running the selected backend.
func nextRequested() bool {
	route, err := nextRoute()
	return err != nil || route != ""
}

func nextRoute() (string, error) {
	route, err := identity.FamilyRoute(os.Getenv(nextEnv))
	if err != nil {
		return "", fmt.Errorf("%s: %w", nextEnv, err)
	}
	if route != "" && !RustEngineEnabled() {
		return "", fmt.Errorf("%s requires the Rust graph engine", nextEnv)
	}
	return route, nil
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
	ctx, cancel := context.WithTimeout(ctx, rustEngineProbeTimeout)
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
