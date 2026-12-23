//go:build !windows

package sem

import (
	"os"
	"syscall"
)

// openedFileIdentity returns the link count and the device/inode pair of the open file.
func openedFileIdentity(_ *os.File, info os.FileInfo) (links, device, inode uint64, ok bool) {
	stat, ok := info.Sys().(*syscall.Stat_t)
	if !ok {
		return 0, 0, 0, false
	}
	return uint64(stat.Nlink), uint64(stat.Dev), uint64(stat.Ino), true //nolint:unconvert // Field widths vary across platforms.
}
