//go:build linux || darwin

package sem

import (
	"io"
	"os"
	"path/filepath"
)

// copyStoreDescriptor publishes a complete, immutable copy without ever
// replacing another writer's store. All failures leave the original private
// descriptor available. Never emulate an exclusive rename with a stat.
func copyStoreDescriptor(directory *os.Root, source, target string) {
	if filepath.Base(source) != source || filepath.Base(target) != target {
		return
	}
	info, err := directory.Lstat(source)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return
	}
	input, err := openSearchVerifyRegularFile(directory, source)
	if err != nil {
		return
	}
	defer input.Close()
	if opened, err := input.Stat(); err != nil || !os.SameFile(opened, info) {
		return
	}
	file, name, err := createRootTemp(directory, "store")
	if err != nil {
		return
	}
	n, err := io.CopyN(file, input, info.Size())
	if closeErr := file.Close(); err != nil || closeErr != nil || n != info.Size() {
		_ = directory.Remove(name)
		return
	}
	if !renameStoreExclusive(directory, name, target) {
		_ = directory.Remove(name)
	}
}
