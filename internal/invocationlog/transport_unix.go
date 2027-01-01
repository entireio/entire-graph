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

// Keep the socket name below sockaddr_un's length limit even for long homes.
func endpoint(dir string) (string, error) {
	base := fmt.Sprintf("/tmp/entire-graph-%d", os.Getuid())
	if err := os.Mkdir(base, 0700); err != nil && !os.IsExist(err) {
		return "", err
	}
	info, err := os.Lstat(base)
	if err != nil {
		return "", err
	}
	if !info.IsDir() || info.Mode().Perm()&0077 != 0 || info.Sys().(*syscall.Stat_t).Uid != uint32(os.Getuid()) {
		return "", fmt.Errorf("unsafe IPC directory %s", base)
	}
	return filepath.Join(base, fmt.Sprintf("%x", sha256.Sum256([]byte(dir)))[:32]), nil
}
func listen(addr string) (net.Listener, error) { return net.Listen("unix", addr) }
func dial(addr string) (net.Conn, error)       { return net.DialTimeout("unix", addr, time.Second) }
func detach(cmd *exec.Cmd)                     { cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true} }

func stale(err error) bool { return errors.Is(err, syscall.ECONNREFUSED) }
