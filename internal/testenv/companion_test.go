//go:build darwin || linux

package testenv

import (
	"bytes"
	"crypto/sha256"
	"os"
	"path/filepath"
	"testing"
)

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
