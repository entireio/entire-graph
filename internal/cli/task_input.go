package cli

import (
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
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

// Query and context need the whole task for ranking. Bound a file or pipe
// before buffering it, and reject oversized tasks instead of truncating them.
// Explain streams its build log and does not use this limit.
const maxTaskInputBytes = 1 << 20

func readTaskInput(path string, stdin io.Reader) (string, error) {
	input, err := openTextInput(path, stdin)
	if err != nil {
		return "", err
	}
	defer input.Close()
	data, err := io.ReadAll(io.LimitReader(input, maxTaskInputBytes+1))
	if err != nil {
		return "", err
	}
	if len(data) > maxTaskInputBytes {
		return "", fmt.Errorf("task text exceeds %d bytes", maxTaskInputBytes)
	}
	text := string(data)
	if strings.TrimSpace(text) == "" {
		return "", errors.New("task text is empty")
	}
	return text, nil
}
