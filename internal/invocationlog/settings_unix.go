//go:build !windows

package invocationlog

import (
	"os"
	"syscall"
)

func lockSettings(f *os.File) error {
	return syscall.Flock(int(f.Fd()), syscall.LOCK_EX)
}
