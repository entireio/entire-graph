// Package childproc configures background helpers spawned by Graph.
package childproc

import (
	"os/exec"
	"syscall"

	"golang.org/x/sys/windows"
)

// NoWindow prevents a console helper from opening a window in a detached hook.
func NoWindow(cmd *exec.Cmd) {
	if cmd.SysProcAttr == nil {
		cmd.SysProcAttr = &syscall.SysProcAttr{}
	}
	cmd.SysProcAttr.CreationFlags |= windows.CREATE_NO_WINDOW
}
