package sem

import (
	"crypto/sha256"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// TestCompareBundledDigest pins the release build's check: the bundled companion's bytes must hash
// to the digest the build carries.
func TestCompareBundledDigest(t *testing.T) {
	t.Parallel()
	path := filepath.Join(t.TempDir(), "standalone-graph")
	if err := os.WriteFile(path, []byte("companion"), 0o755); err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256([]byte("companion"))
	if got, err := compareBundledDigest(path, sum[:]); err != nil || got != "matches" {
		t.Fatalf("matching digest: %q, %v", got, err)
	}
	other := sha256.Sum256([]byte("another build"))
	if got, err := compareBundledDigest(path, other[:]); err == nil || got != "differs" || !strings.Contains(err.Error(), "is not the build") {
		t.Fatalf("different digest: %q, %v", got, err)
	}
	if _, err := compareBundledDigest(filepath.Join(t.TempDir(), "missing"), sum[:]); err == nil {
		t.Fatal("a missing companion compared clean")
	}
}

// TestProbeRustEngineAcceptsAnOverrideInAReleaseBuild: an explicit ENTIRE_GRAPH_RUST_BINARY runs
// without a digest pin in a release build (pinnedCompanionDigest), so the probe does not hold it
// to the bundled digest either.
func TestProbeRustEngineAcceptsAnOverrideInAReleaseBuild(t *testing.T) {
	binary := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if binary == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	saved := releaseDigest
	t.Cleanup(func() { releaseDigest = saved })
	foreign := sha256.Sum256([]byte("not this companion"))
	releaseDigest = foreign[:]
	status, err := ProbeRustEngine(t.Context())
	if err != nil || status.Bundled != "" || status.Protocol != rustProviderProtocol {
		t.Fatalf("override in a release build: %+v, %v", status, err)
	}
}

// Even if inventory succeeds first, no header or file may escape before
// an incompatible companion has been rejected. The registry error also
// takes precedence when inventory itself fails.
func TestRoutedSnapshotRejectsIncompatibleRegistry(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "verilog")
	// The Go test executable rejects the companion's registry flag.
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
	repo := cacheTestRepo(t)
	for _, revision := range []string{"", "unknown-revision"} {
		emitted := false
		opts := ProviderSnapshotOptions{Profile: ProfileFull, revision: revision}
		err := StreamSnapshot(t.Context(), repo, "test", opts, func(any) error {
			emitted = true
			return nil
		})
		if emitted || err == nil || !strings.Contains(err.Error(), "family registry") {
			t.Fatalf("revision %q emitted=%t, want registry error, got %v", revision, emitted, err)
		}
	}
}
