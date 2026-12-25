//go:build !darwin && !linux

// Package testenv contains setup shared by the repository's Go test binaries.
package testenv

// CompanionDigest is unavailable without the private-copy test setup.
func CompanionDigest(string) []byte { return nil }
