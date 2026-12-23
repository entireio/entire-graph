//go:build !linux && (!darwin || !cgo || ios)

package membudget

func sampleSystem() systemSample { return systemSample{} }
