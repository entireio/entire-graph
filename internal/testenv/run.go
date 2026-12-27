//go:build darwin || linux

// Package testenv contains setup shared by the repository's Go test binaries.
package testenv

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
)

// Run gives Git-heavy tests a shallow, private temp directory. The standard
// macOS TMPDIR adds several components to every path safety check. Keep custom
// roots, including the one inherited by subprocess tests.
func Run(run func() int, useCompanion bool) int {
	// Allocate the Git trace only after selecting the private temporary root.
	return runWithTempDir(func() int { return OfflineGit(run) }, useCompanion)
}

func runWithTempDir(run func() int, useCompanion bool) int {
	tmp := filepath.Clean(os.TempDir())
	shallow, _ := filepath.Match("/var/folders/*/*/T", strings.TrimPrefix(tmp, "/private"))
	shallow = shallow && runtime.GOOS == "darwin"
	pin := useCompanion && os.Getenv("ENTIRE_GRAPH_TEST_PIN") == "1" && os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != ""
	if !shallow && !pin {
		return run()
	}
	if shallow {
		tmp = "/private/tmp"
	}
	root, err := os.MkdirTemp(tmp, "eg-")
	if err != nil {
		// A sandbox may grant access only to its own temporary directory.
		return run()
	}
	if shallow {
		err = os.Setenv("TMPDIR", root)
	}
	if pin && err == nil {
		// Child processes inherit the executable. Re-executing the test
		// binary for a crash probe must not copy it again.
		if err = os.Unsetenv("ENTIRE_GRAPH_TEST_PIN"); err == nil {
			err = stageCompanion(root, os.Getenv("ENTIRE_GRAPH_RUST_BINARY"))
		}
	}
	code := 1
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
	} else {
		code = run()
	}
	if err := os.RemoveAll(root); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	return code
}
