//go:build darwin || linux

package testenv

import (
	"bytes"
	"crypto/sha256"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

// Exercise TestMain's full setup on ordinary CI runs, even when the job
// itself has not opted into pinning. Return a failure code to check cleanup.
func TestRunPinsCompanionAndCleansUp(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "source")
	raw := []byte("test companion")
	if err := os.WriteFile(source, raw, 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("TMPDIR", tmp)
	if runtime.GOOS == "darwin" {
		// Simulate the default layout even on runners with a custom TMPDIR.
		t.Setenv("TMPDIR", "/var/folders/xx/example/T/")
	}
	t.Setenv("ENTIRE_GRAPH_TEST_PIN", "1")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", source)
	saved := privateCore
	t.Cleanup(func() { privateCore = saved })
	var root string
	code := Run(func() int {
		path := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
		root = filepath.Dir(path)
		sum := sha256.Sum256(raw)
		if path == source || !bytes.Equal(CompanionDigest(path), sum[:]) || CompanionDigest(source) != nil {
			t.Error("expected a pinned private copy and an unpinned original")
		}
		if _, ok := os.LookupEnv("ENTIRE_GRAPH_TEST_PIN"); ok {
			t.Error("child processes would copy the companion again")
		}
		if runtime.GOOS == "darwin" {
			if filepath.Dir(root) != "/private/tmp" || os.TempDir() != root {
				t.Errorf("expected shallow private TMPDIR, got %q for %q", os.TempDir(), root)
			}
		} else if os.TempDir() != tmp || filepath.Dir(root) != tmp {
			t.Errorf("custom TMPDIR changed from %q to %q for %q", tmp, os.TempDir(), root)
		}
		return 17
	}, true)
	if code != 17 || root == "" {
		t.Fatalf("Run returned %d with root %q", code, root)
	}
	if _, err := os.Stat(root); !os.IsNotExist(err) {
		t.Fatalf("private directory %q after Run: %v", root, err)
	}
}

func TestOnlyPrivateGenerationHasPinnedDigest(t *testing.T) {
	root := t.TempDir()
	binary := filepath.Join(root, "original")
	raw := []byte("original")
	if err := os.WriteFile(binary, raw, 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", binary)
	saved := privateCore
	t.Cleanup(func() { privateCore = saved })
	if err := stageCompanion(root, binary); err != nil {
		t.Fatal(err)
	}
	path := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	sum := sha256.Sum256(raw)
	if path == binary || !bytes.Equal(CompanionDigest(path), sum[:]) || CompanionDigest(binary) != nil {
		t.Fatal("only the private executable should have a pinned digest")
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0500 {
		t.Fatal("private copy is writable or accessible to others")
	}
	if err = os.WriteFile(binary, []byte("replaced"), 0700); err != nil {
		t.Fatal(err)
	}
	if got, err := os.ReadFile(path); err != nil || !bytes.Equal(got, raw) {
		t.Fatalf("changing the original changed the generation: %v", err)
	}
	// Replace the private copy without depending on the file system clock
	// ticking between writes. The bytes differ but the size and mtime match.
	if err = os.Chmod(binary, 0500); err != nil {
		t.Fatal(err)
	}
	if err = os.Chtimes(binary, info.ModTime(), info.ModTime()); err != nil {
		t.Fatal(err)
	}
	if err = os.Rename(binary, path); err != nil {
		t.Fatal(err)
	}
	if CompanionDigest(path) != nil {
		t.Fatal("reused the digest after a same-size replacement and mtime restore")
	}
}
