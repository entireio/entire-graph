package sem

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
)

// rustProviderProtocol is the provider request version this host speaks (graph_core::provider).
const rustProviderProtocol = 2

// rustEngineProbeTimeout bounds doctor's engine check. An empty exchange answers in milliseconds.
const rustEngineProbeTimeout = 10 * time.Second

// maxRustEngineProbeOutput bounds what the check keeps of the engine's stdout and stderr.
const maxRustEngineProbeOutput = 64 << 10

// RustEngineStatus is what ProbeRustEngine found.
type RustEngineStatus struct {
	// Engine is the selected engine: "rust", or "go" for the frozen rollback engine, which needs
	// no companion.
	Engine string `json:"engine"`
	// Path is the companion every graph command runs.
	Path string `json:"path,omitempty"`
	// Protocol is the provider request version the companion completed.
	Protocol int `json:"protocol,omitempty"`
	// Bundled compares the companion with the one a release build carries: "matches" or
	// "differs"; empty for a build that bundles none, and under an ENTIRE_GRAPH_RUST_BINARY
	// override.
	Bundled string `json:"bundled,omitempty"`
}

// ProbeRustEngine is doctor's check of the companion. It selects the binary the way a snapshot
// does (rustEnginePath), refuses a bundled one that differs from the build this release carries, and starts
// it through rustCommand for one empty provider exchange of the version this host speaks: a
// missing, non-executable or foreign binary, one that exits at once, and one that does not speak
// this protocol all fail here rather than as a broken pipe in the next command.
func ProbeRustEngine(ctx context.Context) (RustEngineStatus, error) {
	status := RustEngineStatus{Engine: selectedGraphEngine()}
	path, err := routedRustEnginePath(ctx)
	if err != nil || status.Engine == "go" {
		return status, err
	}
	status.Path = path
	// An explicit ENTIRE_GRAPH_RUST_BINARY is a supported override that snapshots run without a
	// digest pin (pinnedCompanionDigest), so only the bundled companion is held to the digest.
	if releaseDigest != nil && os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		bundled, err := compareBundledDigest(path, releaseDigest)
		status.Bundled = bundled
		if err != nil {
			return status, err
		}
	}
	ctx, cancel := commandlimit.Bound(ctx, path, rustEngineProbeTimeout)
	defer cancel()
	var request bytes.Buffer
	encoder := json.NewEncoder(&request)
	if err := encoder.Encode(map[string]any{"version": rustProviderProtocol, "key": "doctor", "profile": ProfileSyntaxOnly, "workers": 1}); err != nil {
		return status, err
	}
	if err := encoder.Encode(nil); err != nil {
		return status, err
	}
	var stdout, stderr bytes.Buffer
	cmd := rustCommand(ctx, path, rustProviderMode)
	cmd.Raw.Stdin = &request
	cmd.Raw.Stdout = &probeBuffer{buffer: &stdout}
	cmd.Raw.Stderr = &probeBuffer{buffer: &stderr}
	cmd.Raw.WaitDelay = time.Second
	if err := cmd.Run(); err != nil {
		detail := err.Error()
		if ctx.Err() != nil {
			detail = "no answer within " + rustEngineProbeTimeout.String()
		}
		if line, _, _ := strings.Cut(strings.TrimSpace(stderr.String()), "\n"); line != "" {
			detail += ": " + line
		}
		return status, fmt.Errorf("Rust graph engine %q failed to start a provider exchange (%s)", path, detail)
	}
	// The exchange ends with the done record; a binary that is not the companion, or one that
	// stopped early, does not write it.
	var last string
	scanner := bufio.NewScanner(bytes.NewReader(stdout.Bytes()))
	scanner.Buffer(make([]byte, 0, 4096), maxRustEngineProbeOutput)
	for scanner.Scan() {
		if line := strings.TrimSpace(scanner.Text()); line != "" {
			last = line
		}
	}
	var done struct {
		RecordType string `json:"record_type"`
	}
	if json.Unmarshal([]byte(last), &done) != nil || done.RecordType != "done" {
		return status, fmt.Errorf("Rust graph engine %q exited without completing a version %d provider exchange; it is not the companion this entire-graph speaks to", path, rustProviderProtocol)
	}
	status.Protocol = rustProviderProtocol
	return status, nil
}

// compareBundledDigest reports whether the companion at path is the one a release build bundles:
// "matches", or "differs" with an error.
func compareBundledDigest(path string, digest []byte) (string, error) {
	content, err := os.ReadFile(path)
	if err != nil {
		return "", fmt.Errorf("Rust graph engine: %w", err)
	}
	sum := sha256.Sum256(content)
	if !bytes.Equal(sum[:], digest) {
		return "differs", fmt.Errorf("Rust graph engine %q is not the build this entire-graph bundles (sha256 %x, want %x)", path, sum, digest)
	}
	return "matches", nil
}

// probeBuffer keeps the first maxRustEngineProbeOutput bytes and reports every write as complete,
// so the child never blocks on a full pipe.
type probeBuffer struct{ buffer *bytes.Buffer }

func (p *probeBuffer) Write(data []byte) (int, error) {
	if room := maxRustEngineProbeOutput - p.buffer.Len(); room > 0 {
		p.buffer.Write(data[:min(room, len(data))])
	}
	return len(data), nil
}
