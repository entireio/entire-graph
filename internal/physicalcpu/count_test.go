//go:build cgo && (darwin || linux)

package physicalcpu

import (
	"runtime"
	"testing"
)

func TestCount(t *testing.T) {
	if n := Count(); n < 1 || n > runtime.NumCPU() {
		t.Fatalf("physical cores = %d, want 1..%d", n, runtime.NumCPU())
	}
}
