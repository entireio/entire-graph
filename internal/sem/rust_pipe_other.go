//go:build !windows

package sem

import (
	"errors"
	"syscall"
)

func providerPipeBroken(err error) bool {
	return errors.Is(err, syscall.EPIPE)
}
