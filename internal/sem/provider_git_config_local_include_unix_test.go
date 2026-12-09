//go:build !windows

package sem

import (
	"path/filepath"
	"syscall"
	"testing"
	"time"
)

// An included FIFO must be refused without blocking, exactly like a FIFO
// .git/config (TestGitMetadataGuardRejectsBlockingSpecialMetadataFiles).
func TestGitMetadataGuardRejectsBlockingLocalInclude(t *testing.T) {
	repo, gitDir := gitConfigPreflightFixture(t)
	if err := syscall.Mkfifo(filepath.Join(gitDir, "extra"), 0o600); err != nil {
		t.Fatal(err)
	}
	writeGitFile(t, gitDir, "config", "[include]\n\tpath = extra\n")

	done := make(chan bool, 1)
	go func() { done <- gitMetadataSafeForSubprocess(repo) }()
	select {
	case safe := <-done:
		if safe {
			t.Fatal("included FIFO passed the pre-subprocess guard")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("metadata guard blocked while inspecting an included FIFO")
	}
}
