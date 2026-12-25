package sem

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"

	"github.com/klauspost/compress/zstd"
)

// A full archive can be read-only. Use its sibling only if it matches
// this host. A copied host may instead need its own version beside it.
func installBundledCore(sibling string, packed, digest []byte) (string, error) {
	if len(digest) != sha256.Size {
		return "", fmt.Errorf("invalid bundled companion digest")
	}
	// Inspect just the frame header. A matching installation never needs to
	// decompress the bundled copy or allocate a decoder.
	var header zstd.Header
	if err := header.Decode(packed); err != nil {
		return "", fmt.Errorf("read bundled companion header: %w", err)
	}
	if !header.HasFCS || header.FrameContentSize == 0 || header.FrameContentSize > 1<<31-1 {
		return "", fmt.Errorf("invalid bundled companion size")
	}
	size := int(header.FrameContentSize)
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
		if matchesCompanion(sibling, size, digest) {
			return sibling, nil
		}
	case err != nil:
		return "", err
	case !st.Mode().IsRegular():
		return "", fmt.Errorf("refusing non-regular installed companion %q", path)
	case matchesCompanion(path, size, digest):
		return path, nil
	}

	// Publish only closed, complete executables. A corrupt regular copy
	// can be repaired without modifying any other hard links to it.
	f, err := os.CreateTemp(dir, ".graph-core-*")
	if err != nil {
		return "", err
	}
	defer os.Remove(f.Name())
	if err = extractBundledCore(f, packed, int64(size), digest); err == nil {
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
	if err != nil && !matchesCompanion(path, size, digest) {
		return "", fmt.Errorf("install Rust companion: %w", err)
	}
	return path, nil
}

// Bound both the decoder window and the output. Reading one byte past the
// declared length forces the decoder to check its checksum before publication.
func extractBundledCore(dst io.Writer, packed []byte, size int64, digest []byte) error {
	r, err := zstd.NewReader(bytes.NewReader(packed), zstd.WithDecoderConcurrency(1), zstd.WithDecoderMaxWindow(2<<20))
	if err != nil {
		return fmt.Errorf("read bundled companion: %w", err)
	}
	defer r.Close()
	h := sha256.New()
	n, err := io.Copy(io.MultiWriter(dst, h), io.LimitReader(r, size+1))
	if err != nil {
		return fmt.Errorf("extract bundled companion: %w", err)
	}
	if n != size || !bytes.Equal(h.Sum(nil), digest) {
		return fmt.Errorf("bundled companion differs from its build size or digest")
	}
	return nil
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
