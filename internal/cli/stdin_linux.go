package cli

import "golang.org/x/sys/unix"

func terminalInputFD(fd uintptr) bool {
	_, err := unix.IoctlGetTermios(int(fd), unix.TCGETS)
	return err == nil
}
