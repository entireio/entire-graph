package sem

import (
	"os"

	"golang.org/x/sys/unix"
)

// This name is a single validated staging component. Resolve it relative
// to the pinned directory, never through a reconstructed absolute path.
func unlinkLegacyStaging(dir *os.Root, name string, file *os.File) bool {
	parent, err := dir.Open(".")
	if err != nil {
		return false
	}
	defer parent.Close()
	if file.Close() != nil {
		return false
	}
	const atNoDeleteBusy = 0x4000 // AT_NODELETEBUSY in sys/fcntl.h
	return unix.Unlinkat(int(parent.Fd()), name, atNoDeleteBusy) == nil
}
