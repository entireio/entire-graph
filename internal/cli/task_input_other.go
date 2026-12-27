//go:build !unix && !windows

package cli

import (
	"context"
	"os"
)

func readTaskFile(_ context.Context, f *os.File, p []byte) (int, error) {
	return f.Read(p)
}
