//go:build !linux && !windows && (!darwin || !cgo)

package sem

// No reliable probe for an untagged writer on this platform.
func probeLegacyStaging([]stagingFile, *reclaimBudget) {}
