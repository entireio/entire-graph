//go:build !cgo

package sem

import "os"

// A dry run cannot use the kernel's conditional unlink.
func legacyStagingBusy(_ *os.Root, _ string, dryRun bool) bool { return dryRun }
