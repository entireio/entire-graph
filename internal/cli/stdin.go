//go:build darwin || dragonfly || freebsd || netbsd || openbsd || linux || windows

package cli

import "os"

// A redirected null device is also a character device. Inspect the open
// descriptor, even when its name is just "stdin" or "stdout".
func isTerminalFile(f *os.File) bool {
	if f == nil {
		return false
	}
	conn, err := f.SyscallConn()
	if err != nil {
		return false
	}
	var terminal bool
	err = conn.Control(func(fd uintptr) { terminal = terminalInputFD(fd) })
	return err == nil && terminal
}
