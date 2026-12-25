package sem

import (
	"os"

	"golang.org/x/sys/unix"
)

func cloneStore(_ *os.Root, src, dst *os.File, _ string) error {
	return unix.IoctlFileClone(int(dst.Fd()), int(src.Fd()))
}
