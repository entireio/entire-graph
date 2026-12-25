package sem

import (
	"bytes"
	"crypto/sha256"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"sync"
	"testing"

	"github.com/klauspost/compress/zstd"
)

func TestInstallBundledCore(t *testing.T) {
	core := []byte("trusted worker")
	digest := sha256.Sum256(core)
	w, err := zstd.NewWriter(nil, zstd.WithEncoderConcurrency(1), zstd.WithSingleSegment(true))
	if err != nil {
		t.Fatal(err)
	}
	packed := w.EncodeAll(core, nil)
	w.Close()
	install := func(sibling string) (string, error) {
		return installBundledCore(sibling, packed, digest[:])
	}
	writeWorker := func(t *testing.T, path string, data []byte) {
		t.Helper()
		if err := os.WriteFile(path, data, 0700); err != nil {
			t.Fatal(err)
		}
	}
	t.Run("matching archive", func(t *testing.T) {
		sibling := filepath.Join(t.TempDir(), "standalone-graph")
		writeWorker(t, sibling, core)
		// A damaged embedded stream with a readable size proves that the
		// matching executable is used without inflating the copy.
		unreadable := bytes.Clone(packed)
		unreadable[len(unreadable)-1] ^= 1
		if got, err := installBundledCore(sibling, unreadable, digest[:]); err != nil || got != sibling {
			t.Fatalf("got %q, %v", got, err)
		}
	})
	t.Run("invalid bundle never publishes", func(t *testing.T) {
		dir := t.TempDir()
		badCRC := bytes.Clone(packed)
		badCRC[len(badCRC)-1] ^= 1
		for name, broken := range map[string][]byte{
			"missing": nil, "truncated": packed[:len(packed)-6], "checksum": badCRC,
			"extra frame": bytes.Repeat(packed, 2), "digest": packed,
		} {
			want := digest
			if name == "digest" {
				want[0] ^= 1
			}
			if _, err := installBundledCore(filepath.Join(dir, "standalone-graph"), broken, want[:]); err == nil {
				t.Errorf("%s: accepted a damaged companion", name)
			}
			if files, err := os.ReadDir(dir); err != nil || len(files) != 0 {
				t.Fatalf("%s: left files %v, %v", name, files, err)
			}
		}
	})
	t.Run("stale sibling and corrupt private copy", func(t *testing.T) {
		sibling := filepath.Join(t.TempDir(), "standalone-graph")
		stale := bytes.Repeat([]byte{'x'}, len(core))
		writeWorker(t, sibling, stale)
		path, err := install(sibling)
		if err != nil || path == sibling || !matchesCompanion(path, len(core), digest[:]) {
			t.Fatalf("got %q, %v", path, err)
		}
		for _, damage := range [][]byte{stale, stale[:1]} {
			writeWorker(t, path, damage)
			if got, err := install(sibling); err != nil || got != path || !matchesCompanion(got, len(core), digest[:]) {
				t.Fatalf("repair got %q, %v", got, err)
			}
		}
		if got, err := os.ReadFile(sibling); err != nil || !bytes.Equal(got, stale) {
			t.Fatal("overwrote a different release's sibling")
		}
		if err := os.Remove(path); err != nil {
			t.Fatal(err)
		}
		if err := os.Mkdir(path, 0700); err != nil {
			t.Fatal(err)
		}
		if _, err := install(sibling); err == nil {
			t.Fatal("replaced a non-regular file")
		}
	})
	t.Run("concurrent first use", func(t *testing.T) {
		dir := t.TempDir()
		var wg sync.WaitGroup
		for range 12 {
			wg.Go(func() {
				path, err := install(filepath.Join(dir, "standalone-graph"))
				if err != nil || !matchesCompanion(path, len(core), digest[:]) {
					t.Errorf("incomplete worker %q, %v", path, err)
				}
			})
		}
		wg.Wait()
		if files, err := os.ReadDir(dir); err != nil || len(files) != 1 {
			t.Fatalf("unexpected install contents %v, %v", files, err)
		}
	})
	t.Run("unwritable directory", func(t *testing.T) {
		if runtime.GOOS == "windows" || os.Geteuid() == 0 {
			t.Skip("requires unprivileged Unix directory permissions")
		}
		dir := t.TempDir()
		if err := os.Chmod(dir, 0500); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { os.Chmod(dir, 0700) })
		if _, err := install(filepath.Join(dir, "standalone-graph")); err == nil {
			t.Fatal("unexpected install success")
		}
	})
}

func TestReleaseIdentityDoesNotInstallCompanion(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", "")
	oldDigest, oldCompanion := releaseDigest, releaseCompanion
	t.Cleanup(func() { releaseDigest, releaseCompanion = oldDigest, oldCompanion })
	digest := sha256.Sum256([]byte("release"))
	releaseDigest = digest[:]
	releaseCompanion = func() (string, error) {
		t.Fatal("cache or status lookup tried to install the worker")
		return "", nil
	}
	for _, engine := range []string{"", "rust"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		caps := Capabilities()
		if !RustEngineEnabled() || !slices.Contains(caps.SemanticLanguages, "Svelte") || len(caps.RelationSupportByLanguage["Verilog"]) == 0 ||
			len(caps.RelationSupportByLanguage["Fortran"]) == 0 ||
			len(caps.RelationSupportByLanguage["Visual Basic .NET"]) == 0 {
			t.Fatalf("missing release capabilities for engine %q", engine)
		}
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	if got, err := cacheEngineDigest(); err != nil || !bytes.Equal(got, digest[:]) {
		t.Fatalf("cache identity %x, %v", got, err)
	}
	var status bytes.Buffer
	if !writeHeadEngineKey(&status) || !bytes.Contains(status.Bytes(), digest[:]) {
		t.Fatal("status key missed release identity")
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	if !RustEngineEnabled() {
		t.Fatal("missing explicit override changed the selected engine")
	}
	if _, err := rustEnginePath(); err == nil {
		t.Fatal("bundled engine masked missing explicit override")
	}
	if _, err := cacheEngineDigest(); err == nil {
		t.Fatal("ignored explicit override")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if got, err := cacheEngineDigest(); err != nil || got != nil {
		t.Fatal("Go rollback depended on release identity")
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", "")
	if RustEngineEnabled() {
		t.Fatal("Go rollback advertised Rust capabilities")
	}
}
