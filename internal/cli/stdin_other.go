//go:build !darwin && !dragonfly && !freebsd && !netbsd && !openbsd && !linux && !windows

package cli

import "os"

func inputIsTerminal(f *os.File) bool {
	return isTerminalReader(f)
}
