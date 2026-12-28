//go:build !darwin && !linux

package main

import (
	"context"
	"errors"
	"os"
)

func lockSnapshot(context.Context, string) (*os.File, error) {
	return nil, errors.New("local snapshot caching requires Linux or macOS")
}
