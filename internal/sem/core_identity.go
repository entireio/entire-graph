package sem

import (
	"bytes"
	"context"
	"fmt"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
)

// Refuse pre-switch companions and mismatched revisions before sending source.
// Cache key derivation never starts a subprocess.
func verifiedCorePath(ctx context.Context) (string, error) {
	path, err := rustEnginePath()
	if err != nil {
		return "", err
	}
	if err := verifyCoreIdentity(ctx, path); err != nil {
		return "", err
	}
	return path, nil
}

// Tests can simulate a cache upgrade by overriding the active revisions.
// The executable must always match the host as it was compiled.
var compiledCoreIdentity = IdentityRevision()

func verifyCoreIdentity(ctx context.Context, path string) error {
	ctx, cancel := commandlimit.Bound(ctx, path, rustEngineProbeTimeout)
	defer cancel()
	var output bytes.Buffer
	cmd := rustCommand(ctx, path, "--core-identity-v1")
	cmd.Raw.Stdout = &probeBuffer{buffer: &output}
	cmd.Raw.WaitDelay = time.Second
	if err := cmd.Run(); err != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return fmt.Errorf("cannot read core identity from %q: %w", path, err)
	}
	if output.String() != compiledCoreIdentity {
		return fmt.Errorf("core identity in %q differs from the host", path)
	}
	return nil
}

// A view can contain a bundled stylesheet without itself being minified.
// Keep this host check aligned with the Blade backend. The normal source
// byte limit has already been applied before calling this function.
func bladeStyleOnly(language, source string) bool {
	if language != "Blade" {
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
