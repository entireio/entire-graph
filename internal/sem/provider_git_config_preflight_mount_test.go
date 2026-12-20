//go:build linux || darwin || dragonfly || freebsd || openbsd

package sem

import (
	"os"
	"path/filepath"
	"testing"
)

func TestGitMetadataConfigGuardChecksCoreWorktreeMountBeforeLookup(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	if err := os.WriteFile(filepath.Join(gitDir, "config"), []byte("[core]\nworktree = ../trap\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	resolver, err := newSameVolumePathResolver(repo)
	if err != nil {
		t.Fatal(err)
	}
	defer resolver.Close()

	trap := filepath.Join(repo, "trap")
	if _, err := os.Lstat(trap); !os.IsNotExist(err) {
		t.Fatalf("synthetic mount target Lstat = %v, want missing", err)
	}
	resolver.mounts.addMountPoint(filepath.Clean(resolver.anchor.mapBase(trap)))
	if gitMetadataDirectoryPathsSafeWithResolver(resolver, gitDir) {
		t.Fatal("core.worktree known mount passed metadata preflight")
	}

	// Repository setup reads core.worktree directly from config, even when
	// the ordinary config API reports a later value from an include.
	const config = "[core]\nworktree = ../trap\n[include]\npath = extra\n"
	writeGitFile(t, gitDir, "extra", "[core]\nworktree = ..\n")
	writeGitFile(t, gitDir, "config", config)
	if gitMetadataDirectoryPathsSafeWithResolver(resolver, gitDir) {
		t.Fatal("included worktree hid the repository setup path")
	}
	writeGitFile(t, gitDir, "config", config+"[core]\nworktree = ..\n")
	if !gitMetadataDirectoryPathsSafeWithResolver(resolver, gitDir) {
		t.Fatal("later direct worktree did not replace both values")
	}
}
