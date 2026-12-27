//go:build darwin || linux

package testenv

import (
	"crypto/sha256"
	"fmt"
	"io"
	"os"
	"path/filepath"

	"golang.org/x/sys/unix"
)

// Only the test binary owns this generation. TestMain creates it before
// starting any tests and removes it after they all finish. No production
// initialization or environment setting can populate it.
var privateCore struct {
	path   string
	info   unix.Stat_t
	digest []byte
}

func stageCompanion(root, source string) error {
	in, err := os.Open(source)
	if err != nil {
		return err
	}
	defer in.Close()
	original, err := in.Stat()
	if err != nil {
		return err
	}
	if !filepath.IsAbs(source) || !original.Mode().IsRegular() || original.Mode().Perm()&0111 == 0 {
		return fmt.Errorf("invalid test companion %q", source)
	}
	path := filepath.Join(root, "standalone-graph")
	out, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	h := sha256.New()
	n, err := io.Copy(io.MultiWriter(out, h), in)
	if err == nil {
		err = out.Chmod(0500)
	}
	if closeErr := out.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	var info unix.Stat_t
	if err = unix.Lstat(path, &info); err != nil {
		return err
	}
	if n != original.Size() || info.Size != n || n == 0 {
		return fmt.Errorf("incomplete test companion %q", source)
	}
	if err = os.Setenv("ENTIRE_GRAPH_RUST_BINARY", path); err != nil {
		return err
	}
	privateCore.path, privateCore.info, privateCore.digest = path, info, h.Sum(nil)
	return nil
}

// CompanionDigest recognizes only TestMain's private, read-only executable.
// Tests that override the path, including replacement tests, hash real bytes.
func CompanionDigest(path string) []byte {
	if path == "" || path != privateCore.path {
		return nil
	}
	// Only copies created here qualify. Also reject replacement, chmod
	// and in-place writes even if a test restores the original mtime.
	// x/sys/unix.Stat_t calls the change time Ctim on both Darwin and Linux.
	var st unix.Stat_t
	old := &privateCore.info
	if unix.Lstat(path, &st) != nil || st.Dev != old.Dev || st.Ino != old.Ino || st.Ctim != old.Ctim ||
		st.Size != old.Size || st.Mode != old.Mode {
		return nil
	}
	return privateCore.digest
}
