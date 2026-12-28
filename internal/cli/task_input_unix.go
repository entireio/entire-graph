//go:build unix

package cli

import (
	"context"
	"os"

	"golang.org/x/sys/unix"
)

// Inherited stdin is often a blocking descriptor that does not support Go
// read deadlines. Wait for readability without changing the caller's flags
// or deadlines. Bound each wait so cancellation also works on an idle pipe.
func readTaskFile(ctx context.Context, f *os.File, p []byte) (int, error) {
	conn, err := f.SyscallConn()
	if err != nil {
		return 0, err
	}
	for {
		var ready int
		var pollErr error
		if err := conn.Read(func(fd uintptr) bool {
			fds := []unix.PollFd{{Fd: int32(fd), Events: unix.POLLIN}}
			ready, pollErr = unix.Poll(fds, 50)
			return true // return to check the context and any caller deadline
		}); err != nil {
			return 0, err
		}
		if err := ctx.Err(); err != nil {
			return 0, err
		}
		if pollErr == unix.EINTR {
			continue
		}
		if pollErr != nil {
			return 0, pollErr
		}
		if ready != 0 {
			return f.Read(p)
		}
	}
}
