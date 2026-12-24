//go:build !windows

package childproc

import "os/exec"

// NoWindow is only needed on Windows.
func NoWindow(cmd *exec.Cmd) {}
