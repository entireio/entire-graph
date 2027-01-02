package sem

import (
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"
	"unsafe"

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
		for _, flag := range []string{rustProviderMode, rustParseMode, rustMVerdictMode, rustSQLContextMode} {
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

// Run the probe in its own process so attaching to the worker's console
// cannot change the console of the test runner or any concurrent test.
func TestWindowsParserWorkerConsole(t *testing.T) {
	const marker = "ENTIRE_GRAPH_TEST_PARSER_CONSOLE"
	mode := os.Getenv(marker)
	if mode == "" {
		self, err := os.Executable()
		if err != nil {
			t.Fatal(err)
		}
		for _, route := range []string{"", "all"} {
			t.Setenv("ENTIRE_GRAPH_NEXT", route)
			for _, mode := range []string{"detached", "windowless", "inherited"} {
				cmd := exec.CommandContext(t.Context(), self, "-test.run=^TestWindowsParserWorkerConsole$")
				cmd.Env = append(os.Environ(), marker+"="+mode)
				flags := uint32(windows.DETACHED_PROCESS)
				if mode == "inherited" {
					// Supply a private attached console without opening a window.
					flags = windows.CREATE_NO_WINDOW
				}
				cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: flags}
				if out, err := cmd.CombinedOutput(); err != nil {
					t.Errorf("route=%q mode=%s: %v: %s", route, mode, err, out)
				}
			}
		}
		return
	}

	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	binary, err := rustEnginePath()
	if err != nil {
		t.Fatal(err)
	}
	cmd := rustCommand(t.Context(), binary, rustParseMode)
	// Model a detached library host as well as the normal windowless
	// launcher and a companion inheriting its caller's console.
	if mode == "detached" {
		cmd.Raw.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.DETACHED_PROCESS}
	}
	in, err := cmd.Raw.StdinPipe()
	if err != nil {
		t.Fatal(err)
	}
	out, err := cmd.Raw.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() {
		in.Close()
		if err := cmd.Wait(); err != nil {
			t.Error(err)
		}
	}()
	// A successful reply leaves the native worker idle on its pipe.
	pipe := parsePipe{command: cmd, stdin: in, out: json.NewDecoder(out)}
	entities, _, status, err := pipe.request("live.py", "Python", "Python", "def live(): pass\n")
	if err != nil || status.ParseError || len(entities) == 0 {
		t.Fatalf("parse: %v %+v %v", err, status, entities)
	}
	parent := uint32(cmd.Raw.Process.Pid)
	worker := parserWorkerPID(t, parent, filepath.Base(binary))
	kernel := windows.NewLazySystemDLL("kernel32.dll")
	if mode != "inherited" {
		if ok, _, err := kernel.NewProc("AttachConsole").Call(uintptr(worker)); ok == 0 {
			t.Fatalf("attach to worker %d: %v", worker, err)
		}
	}
	var ids [8]uint32
	n, _, err := kernel.NewProc("GetConsoleProcessList").Call(uintptr(unsafe.Pointer(&ids[0])), uintptr(len(ids)))
	if n == 0 || n > uintptr(len(ids)) {
		t.Fatalf("console process count %d: %v", n, err)
	}
	wantShared := mode != "detached"
	if !slices.Contains(ids[:n], worker) || slices.Contains(ids[:n], parent) != wantShared {
		t.Fatalf("unexpected console membership: companion=%d worker=%d ids=%v", parent, worker, ids[:n])
	}
	window, _, _ := kernel.NewProc("GetConsoleWindow").Call()
	if window != 0 {
		if visible, _, _ := windows.NewLazySystemDLL("user32.dll").NewProc("IsWindowVisible").Call(window); visible != 0 {
			t.Fatal("parser worker has a visible console window")
		}
	}
}

func parserWorkerPID(t *testing.T, parent uint32, name string) uint32 {
	t.Helper()
	snapshot, err := syscall.CreateToolhelp32Snapshot(syscall.TH32CS_SNAPPROCESS, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer syscall.CloseHandle(snapshot)
	var entry syscall.ProcessEntry32
	entry.Size = uint32(unsafe.Sizeof(entry))
	for err = syscall.Process32First(snapshot, &entry); err == nil; err = syscall.Process32Next(snapshot, &entry) {
		if entry.ParentProcessID == parent && strings.EqualFold(syscall.UTF16ToString(entry.ExeFile[:]), name) {
			return entry.ProcessID
		}
	}
	t.Fatalf("no parser worker for companion %d: %v", parent, err)
	return 0
}

// A scanner can hold a file without FILE_SHARE_DELETE while a writer
// tries to publish its temporary replacement. The best-effort counts
// write may fail, but it must return and the next write must succeed.
func TestWindowsLockedCountsReplacement(t *testing.T) {
	entry := truncationTestEntry(t)
	var cache cachedSearchSnapshot
	write := func() error { return writeSearchSnapshotCounts(entry, cache) }
	if err := write(); err != nil {
		t.Fatal(err)
	}
	counts := searchSnapshotCountsEntryFor(entry)
	held, err := os.Open(filepath.Join(counts.root, counts.relative))
	if err != nil {
		t.Fatal(err)
	}

	// Reusing identical counts needs no replacement, even while held.
	if err := write(); err != nil {
		t.Fatalf("identical counts: %v", err)
	}
	cache.Snapshot.Header.Stats.Symbols++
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
	if got, _, ok := readSearchSnapshotCounts(entry); !ok || got != 1 {
		t.Fatalf("replacement symbols %d, valid %v", got, ok)
	}
}
