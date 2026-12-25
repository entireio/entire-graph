package testenv

import (
	"os"
	"runtime"
)

// Keep the testing package out of the CLI's dependency tree.
type fixtureT interface {
	Helper()
	TempDir() string
	Cleanup(func())
	Fatal(...any)
	Error(...any)
}

// FixtureDir allocates one private directory directly under the test root.
// An extra path component costs a filesystem check on every guarded open.
func FixtureDir(t fixtureT) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		// Keep testing's retry logic for files still open after process exit.
		return t.TempDir()
	}
	dir, err := os.MkdirTemp("", "eg")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := os.RemoveAll(dir); err != nil {
			t.Error(err)
		}
	})
	return dir
}
