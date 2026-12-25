//go:build !darwin && !linux

package sem

import "os"

func cloneStore(*os.Root, *os.File, *os.File, string) error { return os.ErrInvalid }
