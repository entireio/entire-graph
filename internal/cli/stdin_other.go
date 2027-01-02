//go:build !darwin && !dragonfly && !freebsd && !netbsd && !openbsd && !linux && !windows

package cli

import "os"

// Fall back to the device type where no terminal query is available.
func isTerminalFile(f *os.File) bool {
	if f == nil || f.Name() == os.DevNull {
		return false
	}
	info, err := f.Stat()
	return err == nil && info.Mode()&os.ModeCharDevice != 0
}
