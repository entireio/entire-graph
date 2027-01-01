//go:build !windows

package invocationlog

import (
	"net"
	"os"
	"strings"
	"testing"
)

func TestLocateSkipsStaleSocket(t *testing.T) {
	dir := t.TempDir()
	addr, _, err := locate(dir)
	if err != nil {
		t.Fatal(err)
	}
	l, err := listen(addr)
	if err != nil {
		t.Fatal(err)
	}
	// Model a killed writer without launching or killing a subprocess.
	l.(*net.UnixListener).SetUnlinkOnClose(false)
	defer os.Remove(addr)
	if err := l.Close(); err != nil {
		t.Fatal(err)
	}
	next, conn, err := locate(dir)
	if err != nil || conn != nil || next == addr {
		t.Fatalf("locate after crash: %s, %v, %v", next, conn, err)
	}
	replacement, err := listen(next)
	if err != nil {
		t.Fatal(err)
	}
	defer replacement.Close()
	got, conn, err := locate(dir)
	if err != nil || conn == nil || got != next {
		t.Fatalf("locate replacement: %s, %v, %v", got, conn, err)
	}
	conn.Close()
}

func TestPrivateRuntimeSocket(t *testing.T) {
	root, err := os.MkdirTemp("/tmp", "gr-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(root)
	t.Setenv("XDG_RUNTIME_DIR", root)
	addr, err := endpoint("log")
	if err != nil || !strings.HasPrefix(addr, root+"/") {
		t.Fatalf("runtime socket: %s %v", addr, err)
	}
}

func TestSettingsRejectSymlink(t *testing.T) {
	dir := t.TempDir()
	t.Setenv("ENTIRE_CONFIG_DIR", dir)
	t.Setenv("ENTIRE_GRAPH_LOG", "")
	if err := os.WriteFile(dir+"/target", []byte(`{"graph":{"log":true}}`), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("target", dir+"/settings.json"); err != nil {
		t.Fatal(err)
	}
	if _, err := Load(t.Context(), ""); err == nil {
		t.Fatal("read symlinked settings")
	}
	if _, err := Configure(t.Context(), false); err == nil {
		t.Fatal("updated symlinked settings")
	}
}
