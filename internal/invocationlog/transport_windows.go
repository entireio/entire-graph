package invocationlog

import (
	"crypto/sha256"
	"fmt"
	"net"
	"os/exec"
	"syscall"
	"time"

	"github.com/Microsoft/go-winio"
	"golang.org/x/sys/windows"
)

func endpoint(dir string) (string, error) {
	return fmt.Sprintf(`\\.\pipe\entire-graph-%x`, sha256.Sum256([]byte(dir))), nil
}
func listen(addr string) (net.Listener, error) {
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return nil, err
	}
	return winio.ListenPipe(addr, &winio.PipeConfig{SecurityDescriptor: "D:P(A;;GA;;;" + u.User.Sid.String() + ")"})
}
func dial(addr string) (net.Conn, error) {
	timeout := time.Second
	return winio.DialPipe(addr, &timeout)
}
func detach(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NEW_PROCESS_GROUP | windows.CREATE_NO_WINDOW}
}
