//go:build !linux && !darwin

package sem

import "os"

// Without a root-confined exclusive rename keep the verified private path.
func copyStoreDescriptor(*os.Root, string, string) {}
