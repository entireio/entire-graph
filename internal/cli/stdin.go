//go:build darwin || dragonfly || freebsd || netbsd || openbsd || linux || windows

package cli

import "os"

func inputIsTerminal(f *os.File) bool {
	conn, err := f.SyscallConn()
	if err != nil {
		return false
	}
	var terminal bool
	err = conn.Control(func(fd uintptr) { terminal = terminalInputFD(fd) })
	return err == nil && terminal
}
