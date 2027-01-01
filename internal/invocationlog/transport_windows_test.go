package invocationlog

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/Microsoft/go-winio"
	"golang.org/x/sys/windows"
)

func TestWindowsPipeOwner(t *testing.T) {
	user, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	if err := checkPipeOwner(user.User.Sid); err != nil {
		t.Fatal(err)
	}
	other, err := windows.CreateWellKnownSid(windows.WinWorldSid)
	if err != nil {
		t.Fatal(err)
	}
	if checkPipeOwner(other) == nil || checkPipeOwner(nil) == nil {
		t.Fatal("accepted a foreign or absent owner")
	}
	for _, err := range []error{checkPipeOwner(other), windows.ERROR_ACCESS_DENIED, winio.ErrTimeout} {
		if !stale(err) {
			t.Fatalf("did not skip unavailable slot: %v", err)
		}
	}
	if stale(os.ErrNotExist) {
		t.Fatal("Windows pipes do not leave stale sockets")
	}
}

func TestWindowsDataFallback(t *testing.T) {
	home := t.TempDir()
	t.Setenv("USERPROFILE", home)
	t.Setenv("ENTIRE_PLUGIN_DIR", "")
	t.Setenv("LOCALAPPDATA", "")
	if got := pluginDataDir(""); got != filepath.Join(home, "AppData", "Local", "entire", "plugins", "data", "graph") {
		t.Fatal(got)
	}
}

func TestWindowsPipeSlots(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "log")
	key, err := endpoint(dir)
	if err != nil {
		t.Fatal(err)
	}
	addr := slotAddress(key, 0)
	if addr == slotAddress(key, 1) || addr == slotAddress(dir, 0) {
		t.Fatal("slot names must use both private key and slot index")
	}
}
