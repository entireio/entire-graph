package cli

import (
	"bufio"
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

// The caller owns stdin. Only close files opened for this command.
func openTextInput(path string, stdin io.Reader) (io.ReadCloser, error) {
	if path != "-" {
		return os.Open(path)
	}
	if stdin == nil {
		return nil, errors.New("stdin is unavailable")
	}
	return io.NopCloser(stdin), nil
}

// Decode only marked text. In particular, a UTF-16 build log can be much
// larger than a task, so decode it incrementally before scanning and echoing.
func decodeTextInput(input io.Reader) (io.Reader, error) {
	reader := bufio.NewReader(input)
	// BOMOverride waits for three bytes. Don't hold back even a one-byte
	// line of ordinary build output while waiting for more input.
	first, err := reader.Peek(1)
	if err == io.EOF {
		return reader, nil
	}
	if err != nil {
		return nil, err
	}
	switch first[0] {
	case 0xef, 0xff, 0xfe:
		return transform.NewReader(reader, unicode.BOMOverride(transform.Nop)), nil
	default:
		return reader, nil
	}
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
	// Embedders can also supply a deadline-capable stream. Join the
	// interrupt before clearing its deadline and handing the stream back.
	if stream, ok := r.src.(interface{ SetReadDeadline(time.Time) error }); ok {
		done := make(chan struct{})
		stop := context.AfterFunc(r.ctx, func() {
			_ = stream.SetReadDeadline(time.Now())
			close(done)
		})
		n, err := r.src.Read(p)
		if !stop() {
			<-done
			_ = stream.SetReadDeadline(time.Time{})
			return 0, r.ctx.Err()
		}
		return n, err
	}
	// A plain io.Reader can only observe cancellation between reads.
	return r.src.Read(p)
}

// Query and context need the whole task for ranking. Bound a file or pipe
// before buffering it, and reject oversized tasks instead of truncating them.
// Explain streams its build log and does not use this limit.
const maxTaskInputBytes = 1 << 20

func readTaskInput(ctx context.Context, path string, stdin io.Reader) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	if path == "-" && stdin != nil && ctx.Done() != nil {
		stdin = taskStdin{ctx, stdin}
	}
	input, err := openTextInput(path, stdin)
	if err != nil {
		return "", err
	}
	defer input.Close()
	// A UTF-16 task may shrink or grow when converted to UTF-8. Bound both.
	raw := &io.LimitedReader{R: input, N: maxTaskInputBytes + 1}
	textInput, err := decodeTextInput(raw)
	if err != nil {
		return "", err
	}
	data, err := io.ReadAll(io.LimitReader(textInput, maxTaskInputBytes+1))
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
