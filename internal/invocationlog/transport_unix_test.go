//go:build !windows

package invocationlog

import (
	"net"
	"os"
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
