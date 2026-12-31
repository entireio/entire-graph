package cli

import (
	"context"
	"os"
	"time"

	"golang.org/x/sys/windows"
)

func terminalInputFD(fd uintptr) bool {
	var mode uint32
	return windows.GetConsoleMode(windows.Handle(fd), &mode) == nil
}

// Windows stdin pipes can be synchronous. Interrupt the pending read without
// closing the caller's handle. Join the cancellation callback before returning
// so it cannot cancel a subsequent use of stdin.
func readTaskFile(ctx context.Context, f *os.File, p []byte) (int, error) {
	conn, err := f.SyscallConn()
	if err != nil {
		return 0, err
	}
	readDone := make(chan struct{})
	cancelDone := make(chan struct{})
	stop := context.AfterFunc(ctx, func() {
		defer close(cancelDone)
		_ = conn.Control(func(fd uintptr) {
			// Cancellation can win the race with entry into ReadFile. In
			// that case there is no pending I/O yet to interrupt.
			for windows.CancelIoEx(windows.Handle(fd), nil) == windows.ERROR_NOT_FOUND {
				select {
				case <-readDone:
					return
				case <-time.After(time.Millisecond):
				}
			}
		})
	})
	n, err := f.Read(p)
	close(readDone)
	if !stop() {
		<-cancelDone
		return 0, ctx.Err()
	}
	return n, err
}
