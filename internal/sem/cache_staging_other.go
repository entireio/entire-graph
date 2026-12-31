//go:build !linux && !windows && !darwin

package sem

import "os"

// No reliable probe for an untagged writer on this platform.
func legacyStagingBusy(*os.Root, string, bool) bool       { return true }
func unlinkLegacyStaging(*os.Root, string, *os.File) bool { return false }
