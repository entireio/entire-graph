package sem

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"golang.org/x/sys/windows"
)

func TestWindowsRustCommandNoWindow(t *testing.T) {
	for _, changes := range []bool{false, true} {
		cmd := rustCommand(t.Context(), "standalone-graph.exe", changes)
		if cmd.SysProcAttr == nil || cmd.SysProcAttr.CreationFlags&windows.CREATE_NO_WINDOW == 0 {
			t.Errorf("%v lacks CREATE_NO_WINDOW", cmd.Args)
		}
	}
}

// A scanner can hold a file without FILE_SHARE_DELETE while a writer
// tries to publish its temporary replacement. The best-effort counts
// write may fail, but it must return and the next write must succeed.
func TestWindowsLockedCountsReplacement(t *testing.T) {
	entry := truncationTestEntry(t)
	write := func() error { return writeSearchSnapshotCounts(entry, cachedSearchSnapshot{}) }
	if err := write(); err != nil {
		t.Fatal(err)
	}
	counts := searchSnapshotCountsEntryFor(entry)
	held, err := os.Open(filepath.Join(counts.root, counts.relative))
	if err != nil {
		t.Fatal(err)
	}
	defer held.Close()
	done := make(chan error, 1)
	go func() { done <- write() }()
	select {
	case err := <-done:
		t.Logf("replacement while held: %v", err)
	case <-time.After(5 * time.Second):
		t.Fatal("cache publication blocked by open file")
	}
	if err := held.Close(); err != nil {
		t.Fatal(err)
	}
	if err := write(); err != nil {
		t.Fatalf("retry after release: %v", err)
	}
}
