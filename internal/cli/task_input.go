package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	"golang.org/x/text/encoding/unicode"
	"golang.org/x/text/transform"
)

// A redirected null device is a character device too. Check the descriptor
// before reading, even if stdout is redirected or the task is cancellable.
func terminalInput(stdin io.Reader) bool {
	if stream, ok := stdin.(deadlineStdin); ok {
		stdin = stream.deadlineReader
	}
	f, ok := stdin.(*os.File)
	return ok && f != nil && inputIsTerminal(f)
}

// The caller owns stdin. Only close files opened for this command.
func openTextInput(path string, stdin io.Reader) (io.ReadCloser, error) {
	if path != "-" {
		return os.Open(path)
	}
	if stdin == nil {
		return nil, errors.New("stdin is unavailable")
	}
	if terminalInput(stdin) {
		return nil, errors.New("pipe text to stdin or supply a file path")
	}
	return io.NopCloser(stdin), nil
}

// Decode marked input incrementally for task ranking and diagnostic scanning.
func decodeTextInput(input io.Reader) io.Reader {
	return transform.NewReader(input, unicode.BOMOverride(transform.Nop))
}

type deadlineReader interface {
	io.Reader
	SetReadDeadline(time.Time) error
}

type deadlineStdin struct {
	deadlineReader
	restore time.Time
}

// StdinWithReadDeadline lets query and context interrupt a blocked read on
// a borrowed stream. Pass the stream's current absolute read deadline, or
// time.Time{} if it has none. The caller retains ownership and must not
// change the deadline concurrently. The wrapper does not set an initial
// deadline or close the stream.
func StdinWithReadDeadline(stream deadlineReader, current time.Time) io.Reader {
	if stream == nil {
		return nil
	}
	return deadlineStdin{stream, current}
}

// Keep the read on the command goroutine. A detached reader could consume
// the next command's input after this one has returned.
type taskStdin struct {
	ctx context.Context
	src io.Reader
}

func (r taskStdin) Read(p []byte) (int, error) {
	if err := r.ctx.Err(); err != nil {
		return 0, err
	}
	if f, ok := r.src.(*os.File); ok {
		return readTaskFile(r.ctx, f, p)
	}
	// SetReadDeadline has no matching getter. Only borrow the deadline
	// when the caller has supplied the value to restore.
	if stream, ok := r.src.(deadlineStdin); ok {
		done := make(chan error, 1)
		stop := context.AfterFunc(r.ctx, func() {
			done <- stream.SetReadDeadline(time.Now())
		})
		n, err := stream.Read(p)
		if !stop() {
			// Join the interrupt before restoring the caller's deadline so
			// a late callback cannot expire the next read.
			interruptErr := <-done
			restoreErr := stream.SetReadDeadline(stream.restore)
			if restoreErr != nil {
				return 0, errors.Join(r.ctx.Err(), fmt.Errorf("restoring stdin read deadline: %w", restoreErr))
			}
			if interruptErr != nil {
				return 0, errors.Join(r.ctx.Err(), fmt.Errorf("interrupting stdin: %w", interruptErr))
			}
			return 0, r.ctx.Err()
		}
		return n, err
	}
	// A plain io.Reader can only observe cancellation between reads.
	n, err := r.src.Read(p)
	if canceled := r.ctx.Err(); canceled != nil {
		return 0, canceled
	}
	return n, err
}

// Query and context need the whole task for ranking. Bound a file or pipe
// before buffering it, and reject oversized tasks instead of truncating them.
// Explain streams its build log and does not use this limit.
const maxTaskInputBytes = 1 << 20

func readTaskInput(ctx context.Context, path string, stdin io.Reader) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	input, err := openTextInput(path, stdin)
	if err != nil {
		return "", err
	}
	defer input.Close()
	// A UTF-16 task may shrink or grow when converted to UTF-8. Bound both.
	var source io.Reader = input
	if path == "-" && ctx.Done() != nil {
		source = taskStdin{ctx, stdin}
	}
	raw := &io.LimitedReader{R: source, N: maxTaskInputBytes + 1}
	data, err := io.ReadAll(io.LimitReader(decodeTextInput(raw), maxTaskInputBytes+1))
	if err != nil {
		return "", err
	}
	if err := ctx.Err(); err != nil {
		return "", err
	}
	if raw.N == 0 || len(data) > maxTaskInputBytes {
		return "", fmt.Errorf("task text exceeds %d bytes", maxTaskInputBytes)
	}
	text := string(data)
	if strings.TrimSpace(text) == "" {
		return "", errors.New("task text is empty")
	}
	return text, nil
}
