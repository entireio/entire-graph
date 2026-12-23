//go:build !windows

package cli

import (
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

// TestDiffPositionalPathCheckStaysOnTheRepositoryVolume is the Unix counterpart of an ancestor
// junction to a UNC share: an in-repository link to another filesystem. Checking `ext/null` with
// os.Lstat followed the `ext` link to /dev, so the argument passed as a path; the check must stop
// at the link and treat the argument like any other name that is not a path.
func TestDiffPositionalPathCheckStaysOnTheRepositoryVolume(t *testing.T) {
	t.Parallel()
	repo := twoCommitRepo(t)
	var repoStat, devStat syscall.Stat_t
	if err := syscall.Stat(repo, &repoStat); err != nil {
		t.Fatal(err)
	}
	if err := syscall.Stat("/dev", &devStat); err != nil {
		t.Fatal(err)
	}
	if repoStat.Dev == devStat.Dev {
		t.Skip("/dev is not a distinct filesystem on this host")
	}
	if err := os.Symlink("/dev", filepath.Join(repo, "ext")); err != nil {
		t.Fatal(err)
	}

	_, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "ext/null")
	if err == nil || !strings.Contains(err.Error(), `"ext/null" is neither a path in the repository nor a revision`) {
		t.Fatalf("diff ext/null through a link to /dev: error = %v; want it rejected as not a path", err)
	}
	// Control: a same-volume path through no link still filters.
	if _, err := runDiffCommand(t, repo, "--base", "HEAD~1", "--head", "HEAD", "a.go"); err != nil {
		t.Fatalf("diff a.go: %v", err)
	}
}
