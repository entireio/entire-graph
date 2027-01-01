package invocationlog

import (
	"crypto/sha256"
	"errors"
	"fmt"
	"net"
	"os/exec"
	"path/filepath"
	"syscall"
	"time"

	"github.com/Microsoft/go-winio"
	"golang.org/x/sys/windows"
)

func endpoint(dir string) (string, error) {
	// The host supplies a private per-user plugin data root.
	return writerKey(filepath.Dir(dir))
}

// Derive each slot independently. Seeing one active pipe does not reveal
// the name of the next one. Always verify the connected owner's SID too.
func slotAddress(key string, slot int) string {
	digest := sha256.Sum256([]byte(fmt.Sprintf("otlp-%d-%s", slot, key)))
	return fmt.Sprintf(`\\.\pipe\entire-graph-%x`, digest)
}

func listen(addr string) (net.Listener, error) {
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return nil, err
	}
	return winio.ListenPipe(addr, &winio.PipeConfig{SecurityDescriptor: "O:" + u.User.Sid.String() + "D:P(A;;GA;;;" + u.User.Sid.String() + ")"})
}
func dial(addr string) (net.Conn, error) {
	timeout := time.Second
	c, err := winio.DialPipe(addr, &timeout)
	if err != nil {
		return nil, err
	}
	// A pipe name alone cannot authenticate the server.
	f, ok := c.(interface{ Fd() uintptr })
	if !ok {
		c.Close()
		return nil, fmt.Errorf("cannot identify graph pipe")
	}
	sd, err := windows.GetSecurityInfo(windows.Handle(f.Fd()), windows.SE_KERNEL_OBJECT, windows.OWNER_SECURITY_INFORMATION)
	if err != nil {
		c.Close()
		return nil, err
	}
	owner, _, err := sd.Owner()
	if err != nil {
		c.Close()
		return nil, err
	}
	if err := checkPipeOwner(owner); err != nil {
		c.Close()
		return nil, err
	}
	return c, nil
}

var errForeignPipe = errors.New("graph pipe belongs to another user")

func checkPipeOwner(owner *windows.SID) error {
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return err
	}
	if owner == nil || !owner.Equals(u.User.Sid) {
		return errForeignPipe
	}
	return nil
}
func detach(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NEW_PROCESS_GROUP | windows.CREATE_NO_WINDOW}
}

// An occupied slot can reject the open, stay busy, or allow a connection
// but fail the owner check. No event is sent before dial verifies the SID.
func stale(err error) bool {
	return errors.Is(err, errForeignPipe) || errors.Is(err, windows.ERROR_ACCESS_DENIED) || errors.Is(err, winio.ErrTimeout)
}
