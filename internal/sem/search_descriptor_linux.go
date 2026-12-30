package sem

import (
	"os"

	"golang.org/x/sys/unix"
)

func renameStoreExclusive(directory *os.Root, source, target string) bool {
	dir, err := directory.Open(".")
	if err != nil {
		return false
	}
	defer dir.Close()
	fd := int(dir.Fd())
	return unix.Renameat2(fd, source, fd, target, unix.RENAME_NOREPLACE) == nil
}
