package gitutil

import (
	"testing"
	"time"
)

// Throwaway, never merged: proves the Windows shard watchdog stops and names
// a test that does not return.
func TestDeliberateHangProbe(t *testing.T) {
	t.Log("blocking for an hour")
	time.Sleep(time.Hour)
}
