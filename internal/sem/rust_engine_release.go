//go:build graph_release

package sem

import (
	"crypto/sha256"
	_ "embed"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"sync"
)

// The index installer extracts only entire-graph. The release overlay maps
// this name to the very same executable that goes in the archive.
//
//go:embed standalone-graph.bin
var bundledCore []byte

func init() {
	// Each CLI process has a single executable directory. Avoid re-reading
	// the embedded bytes on every cache and parser lookup.
	releaseCompanion = sync.OnceValues(installBundledCore)
}

// Use a content-specific name so concurrent upgrades cannot swap the
// worker under a running host. Never write into the analyzed repository.
func installBundledCore() (string, error) {
	self, err := os.Executable()
	if err != nil {
		return "", err
	}
	self, err = filepath.EvalSymlinks(self)
	if err != nil {
		return "", err
	}
	dir := filepath.Dir(self)
	digest := sha256.Sum256(bundledCore)
	path := filepath.Join(dir, fmt.Sprintf("standalone-graph-%x", digest))
	if runtime.GOOS == "windows" {
		path += ".exe"
	}
	if _, err := os.Lstat(path); os.IsNotExist(err) {
		f, err := os.CreateTemp(dir, ".graph-core-*")
		if err != nil {
			return "", err
		}
		defer os.Remove(f.Name())
		_, err = f.Write(bundledCore)
		if err == nil {
			err = f.Chmod(0700)
		}
		if closeErr := f.Close(); err == nil {
			err = closeErr
		}
		if err != nil {
			return "", err
		}
		// Publish only complete bytes, without clobbering another first run.
		if err = os.Link(f.Name(), path); err == nil {
			return path, nil
		}
		if !os.IsExist(err) {
			return "", err
		}
	}
	st, err := os.Lstat(path)
	if err != nil {
		return "", err
	}
	if !st.Mode().IsRegular() || st.Size() != int64(len(bundledCore)) {
		return "", fmt.Errorf("invalid installed companion %q", path)
	}
	f, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer f.Close()
	h := sha256.New()
	if _, err := io.Copy(h, f); err != nil {
		return "", err
	}
	if [sha256.Size]byte(h.Sum(nil)) != digest {
		return "", fmt.Errorf("installed companion %q differs from the release", path)
	}
	return path, nil
}
