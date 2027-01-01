//go:build !windows

package invocationlog

import (
	"crypto/sha256"
	"errors"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"syscall"
	"time"
)

// Prefer a private runtime or cache directory. Leave room for the protocol
// and slot suffix in the 104-byte BSD sockaddr_un path.
func endpoint(dir string) (string, error) {
	name := fmt.Sprintf("%x", sha256.Sum256([]byte(dir)))[:32]
	cache, _ := os.UserCacheDir()
	for _, root := range []string{os.Getenv("XDG_RUNTIME_DIR"), cache, "/tmp"} {
		if !filepath.IsAbs(root) {
			continue
		}
		base := filepath.Join(root, fmt.Sprintf("entire-graph-%d", os.Getuid()))
		path := filepath.Join(base, name)
		if len(path+"-otlp-1023") >= 104 {
			continue
		}
		if err := os.MkdirAll(base, 0700); err != nil {
			continue
		}
		info, err := os.Lstat(base)
		if err == nil && info.IsDir() && info.Mode().Perm()&0077 == 0 && info.Sys().(*syscall.Stat_t).Uid == uint32(os.Getuid()) {
			return path, nil
		}
	}
	return "", errors.New("no safe local directory for the graph writer socket")
}
func slotAddress(base string, slot int) string { return fmt.Sprintf("%s-otlp-%d", base, slot) }

func listen(addr string) (net.Listener, error) { return net.Listen("unix", addr) }
func dial(addr string) (net.Conn, error)       { return net.DialTimeout("unix", addr, time.Second) }
func detach(cmd *exec.Cmd)                     { cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true} }

func stale(err error) bool { return errors.Is(err, syscall.ECONNREFUSED) }
