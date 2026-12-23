//go:build windows

package sem

import (
	"os"
	"syscall"
)

// Windows FileInfo omits the link count and volume-scoped file ID.
func openedFileIdentity(file *os.File, _ os.FileInfo) (links, device, inode uint64, ok bool) {
	var info syscall.ByHandleFileInformation
	if err := syscall.GetFileInformationByHandle(syscall.Handle(file.Fd()), &info); err != nil {
		return 0, 0, 0, false
	}
	index := uint64(info.FileIndexHigh)<<32 | uint64(info.FileIndexLow)
	return uint64(info.NumberOfLinks), uint64(info.VolumeSerialNumber), index, true
}
