package sem

import (
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"testing"
	"time"

	"golang.org/x/sys/windows"
)

func TestWindowsRustProviderPipeErrors(t *testing.T) {
	for _, code := range []error{windows.ERROR_BROKEN_PIPE, windows.ERROR_NO_DATA, syscall.EPIPE} {
		if !providerPipeBroken(&os.PathError{Op: "write", Path: "stdin", Err: code}) {
			t.Errorf("missed closed pipe: %v", code)
		}
	}
	if providerPipeBroken(windows.ERROR_ACCESS_DENIED) {
		t.Fatal("access failure classified as a closed pipe")
	}
}

func TestWindowsRustCommandNoWindow(t *testing.T) {
	const marker = "ENTIRE_GRAPH_TEST_RUST_CONSOLE"
	if mode := os.Getenv(marker); mode != "" {
		for _, flag := range []string{rustProviderMode, rustParseMode, rustMVerdictMode} {
			cmd := rustCommand(t.Context(), "standalone-graph.exe", flag)
			hidden := cmd.Raw.SysProcAttr != nil && cmd.Raw.SysProcAttr.CreationFlags&windows.CREATE_NO_WINDOW != 0
			if hidden != (mode == "detached") {
				t.Errorf("%v in %s mode: CREATE_NO_WINDOW=%v", cmd.Raw.Args, mode, hidden)
			}
		}
		return
	}
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for mode, flags := range map[string]uint32{"detached": windows.DETACHED_PROCESS, "attached": windows.CREATE_NO_WINDOW} {
		cmd := exec.CommandContext(t.Context(), self, "-test.run=^TestWindowsRustCommandNoWindow$")
		cmd.Env = append(os.Environ(), marker+"="+mode)
		cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: flags}
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Errorf("%s: %v: %s", mode, err, out)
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

	done := make(chan error, 1)
	go func() { done <- write() }()
	select {
	case err := <-done:
		if !errors.Is(err, windows.ERROR_ACCESS_DENIED) && !errors.Is(err, windows.ERROR_SHARING_VIOLATION) {
			t.Errorf("expected sharing conflict while held, got %v", err)
		}
	case <-time.After(5 * time.Second):
		_ = held.Close()
		t.Fatal("cache publication blocked by open file")
	}
	if err := held.Close(); err != nil {
		t.Fatal(err)
	}
	if err := write(); err != nil {
		t.Fatalf("retry after release: %v", err)
	}
}
