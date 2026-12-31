//go:build !linux && (!darwin || !cgo)

package sem

import "os"

// Use the common owner and file lock checks. Windows also prevents
// unlinking an open staging file through its sharing mode.
func legacyStagingBusy(*os.Root, string) bool { return false }
