package sem

import (
	"os"

	"golang.org/x/sys/unix"
)

// An older writer holds no advisory lock. A read lease cannot be granted
// while another descriptor is open for writing. Drop it immediately.
func legacyStagingBusy(dir *os.Root, name string, _ bool) bool {
	file, err := OpenCacheRegularFile(dir, name)
	if err != nil {
		return true
	}
	defer file.Close()
	_, err = unix.FcntlInt(file.Fd(), unix.F_SETLEASE, unix.F_RDLCK)
	if err == nil {
		_, _ = unix.FcntlInt(file.Fd(), unix.F_SETLEASE, unix.F_UNLCK)
	}
	return err != nil
}

func unlinkLegacyStaging(dir *os.Root, name string, file *os.File) bool {
	return dir.Remove(name) == nil
}
