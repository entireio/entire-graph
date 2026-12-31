//go:build windows

package sem

import (
	"errors"
	"syscall"

	"golang.org/x/sys/windows"
)

func providerPipeBroken(err error) bool {
	return errors.Is(err, windows.ERROR_BROKEN_PIPE) || errors.Is(err, windows.ERROR_NO_DATA) || errors.Is(err, syscall.EPIPE)
}
