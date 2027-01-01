// Package commandlimit bounds host subprocesses, including their pipe readers.
package commandlimit

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"path/filepath"
	"time"
)

type scopeKey struct{}
type timeoutError struct {
	program string
	limit   time.Duration
}

func (e *timeoutError) Error() string {
	return fmt.Sprintf("%s timed out after %s", e.program, e.limit)
}
func (e *timeoutError) Unwrap() error { return context.DeadlineExceeded }

// Run cancels the request on the first child timeout. A fallback that
// normally tolerates an unavailable executable must not hide a hung one.
func Run(ctx context.Context, run func(context.Context) error) error {
	ctx, abort := context.WithCancelCause(ctx)
	defer abort(nil)
	err := run(context.WithValue(ctx, scopeKey{}, abort))
	if cause := context.Cause(ctx); cause != nil {
		var timeout *timeoutError
		if errors.As(cause, &timeout) {
			return timeout
		}
	}
	return err
}

// Bound creates a per-process deadline. Call stop on every exit, after Wait
// for a started command. Earlier cancellation belongs to the caller.
func Bound(ctx context.Context, program string, limit time.Duration) (context.Context, context.CancelFunc) {
	child, cancel := context.WithTimeoutCause(ctx, limit, &timeoutError{filepath.Base(program), limit})
	return child, func() {
		// Wait may observe a late exit before the watcher calls Cancel.
		// Stop the timer first so cleanup sees the final cause before
		// the caller can fall back. Normal cancellation has no timeout.
		cancel()
		propagateTimeout(child)
	}
}

func propagateTimeout(ctx context.Context) {
	if cause, ok := context.Cause(ctx).(*timeoutError); ok {
		if abort, ok := ctx.Value(scopeKey{}).(context.CancelCauseFunc); ok {
			abort(cause)
		}
	}
}

// Guard must run before Start. WaitDelay alone does not limit a live child.
func Guard(ctx context.Context, cmd *exec.Cmd) {
	cmd.WaitDelay = time.Second
	kill := cmd.Cancel
	cmd.Cancel = func() error {
		propagateTimeout(ctx)
		return kill()
	}
}

// CloseOnCancel also unblocks direct reads and writes before Wait when a
// descendant retains an inherited descriptor.
func CloseOnCancel(cmd *exec.Cmd, pipes ...io.Closer) {
	cancel := cmd.Cancel
	if cancel == nil {
		return
	}
	cmd.Cancel = func() error {
		err := cancel()
		for _, p := range pipes {
			_ = p.Close()
		}
		return err
	}
}
