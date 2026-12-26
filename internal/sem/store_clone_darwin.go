package sem

import (
	"os"

	"golang.org/x/sys/unix"
)

// APFS creates a new file, unlike FICLONE. Use the same held directory
// as the destination temporary and clone from the open, verified handle.
func cloneStore(root *os.Root, src, dst *os.File, name string) error {
	dir, err := root.Open(".")
	if err != nil {
		return err
	}
	defer dir.Close()
	if err = dst.Close(); err != nil {
		return err
	}
	if err = root.Remove(name); err != nil {
		return err
	}
	return unix.Fclonefileat(int(src.Fd()), int(dir.Fd()), name, 0)
}
