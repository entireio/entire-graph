package sem

import (
	"path/filepath"
	"testing"
	"time"
)

// TestWorktreePathExistsDoesNotFollowAnAncestorUNCLink checks a path whose ancestor is a link to
// a UNC share. os.Lstat on the whole path follows that ancestor and can dial SMB.
func TestWorktreePathExistsDoesNotFollowAnAncestorUNCLink(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "a.go", "package a\n")
	// 203.0.113.0/24 is TEST-NET-3 (RFC 5737), never routable.
	windowsSymlinkOrSkip(t, `\\203.0.113.1\share\docs`, filepath.Join(repo, "docs"))

	done := make(chan bool)
	go func() { done <- WorktreePathExists(repo, `docs\file.go`) }()
	select {
	case got := <-done:
		if got {
			t.Error(`WorktreePathExists(repo, "docs\\file.go") = true; want false through a UNC link`)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("WorktreePathExists did not return within 5s: it followed the UNC link")
	}
	if !WorktreePathExists(repo, "a.go") {
		t.Error(`WorktreePathExists(repo, "a.go") = false; want true`)
	}
}
