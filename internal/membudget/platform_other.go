//go:build !linux && (!darwin || !cgo || ios)

package membudget

func sampleSystem() systemSample { return systemSample{} }

func residentBytes(int) int64 { return 0 }

func childPIDs(int) []int { return nil }
