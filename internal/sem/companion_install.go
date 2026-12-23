package sem

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
)

// A full archive can be read-only. Use its sibling only if it matches
// this host. A copied host may instead need its own version beside it.
func installBundledCore(sibling string, core, digest []byte) (string, error) {
	if len(digest) != sha256.Size {
		return "", fmt.Errorf("invalid bundled companion digest")
	}
	name := fmt.Sprintf("standalone-graph-%x", digest)
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	dir := filepath.Dir(sibling)
	path := filepath.Join(dir, name)

	// Prefer an existing private copy so a stale sibling never adds a
	// second read on subsequent launches.
	st, err := os.Lstat(path)
	switch {
	case os.IsNotExist(err):
		if matchesCompanion(sibling, len(core), digest) {
			return sibling, nil
		}
	case err != nil:
		return "", err
	case !st.Mode().IsRegular():
		return "", fmt.Errorf("refusing non-regular installed companion %q", path)
	case matchesCompanion(path, len(core), digest):
		return path, nil
	}

	// Publish only closed, complete executables. A corrupt regular copy
	// can be repaired without modifying any other hard links to it.
	if sum := sha256.Sum256(core); !bytes.Equal(sum[:], digest) {
		return "", fmt.Errorf("bundled companion differs from its build digest")
	}
	f, err := os.CreateTemp(dir, ".graph-core-*")
	if err != nil {
		return "", err
	}
	defer os.Remove(f.Name())
	if _, err = f.Write(core); err == nil {
		err = f.Chmod(0700)
	}
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return "", err
	}
	if st == nil {
		// Another process may have won the first-install race.
		err = os.Link(f.Name(), path)
	} else {
		err = os.Rename(f.Name(), path)
	}
	if err != nil && !matchesCompanion(path, len(core), digest) {
		return "", fmt.Errorf("install Rust companion: %w", err)
	}
	return path, nil
}

func matchesCompanion(path string, size int, digest []byte) bool {
	info, err := os.Lstat(path)
	if err != nil || !info.Mode().IsRegular() || info.Size() != int64(size) ||
		(runtime.GOOS != "windows" && info.Mode().Perm()&0111 == 0) {
		return false
	}
	f, err := os.Open(path)
	if err != nil {
		return false
	}
	defer f.Close()
	h := sha256.New()
	_, err = io.Copy(h, f)
	return err == nil && bytes.Equal(h.Sum(nil), digest)
}
