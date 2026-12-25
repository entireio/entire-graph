package sem

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// Each step starts from the previous step's index. The force build writes to
// its own directory so it can never repair state needed by the next step.
func TestIndexExtractionAcrossCommitsAndBranches(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	// Exercise both the growing cache and a trim while the previous reader is open.
	t.Setenv(searchStoreKeepEnv, "2")
	repo, dir := cacheTestRepo(t), t.TempDir()
	// Span several batches, including unchanged callers whose targets
	// change when the symbol is renamed, deleted or reintroduced.
	var callers strings.Builder
	callers.WriteString("package app\ntype T struct{}\nfunc Identity[T any](v T) T { return v }\nvar Hook = Target\nfunc Caller() { Target() }\n")
	for i := range 520 {
		fmt.Fprintf(&callers, "func Caller%d() { Target() }\n", i)
	}
	write(t, repo, "caller.go", callers.String())
	write(t, repo, "target.go", "package app\nfunc Target() {}\n")
	write(t, repo, "lib.ts", "export default function greet() { return 1 }\n")
	write(t, repo, "editor.vue", `<script setup lang="ts">
import greet from './lib'
</script>
<template><button @click="greet">Hello</button></template>
`)
	ancestorTestCommit(t, repo, "base")
	git(t, repo, "branch", "alternate")
	steps := []struct {
		name   string
		edit   func()
		reused int
	}{
		{"base", nil, 0},
		{"one-line edit", func() { write(t, repo, "target.go", "package app\nfunc Renamed() {}\n") }, 4},
		{"rename", func() { git(t, repo, "mv", "target.go", "other.go") }, 4},
		{"delete", func() { git(t, repo, "rm", "other.go") }, 4},
		{"new file", func() { write(t, repo, "new.go", "package app\nfunc Target() {}\n") }, 4},
		{"branch switch", func() {
			git(t, repo, "checkout", "alternate")
			write(t, repo, "app.go", "package app\nfunc Alpha() { Target() }\nfunc Beta() {}\n")
		}, 3},
	}
	index := func(t *testing.T, cache, version string, force bool, want int) IndexStoreStats {
		t.Helper()
		var reused int
		var misses []IndexMiss
		var stats IndexStoreStats
		opts := ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: force, IndexFilesReused: &reused, IndexMisses: &misses, IndexStore: &stats}
		header, hit, err := PreindexProviderSummary(t.Context(), repo, version, opts, cache)
		if err != nil || hit || reused != want {
			t.Fatalf("force=%v hit=%v reused=%d want=%d err=%v", force, hit, reused, want, err)
		}
		if force || want == 0 {
			if stats.Mode != "full" || stats.Kept != 0 || stats.Written == 0 {
				t.Fatalf("expected a full store, got %+v", stats)
			}
		} else if stats.Mode != "incremental" || stats.Kept == 0 {
			t.Fatalf("expected incremental publication, got %+v", stats)
		}
		if len(misses)+reused != header.Stats.Files {
			t.Fatalf("%d files, %d reused, misses %v", header.Stats.Files, reused, misses)
		}
		for _, m := range misses {
			if m.Path == "" || m.Reason == "" || force && m.Reason != "forced rebuild" {
				t.Fatalf("unexpected miss %+v", m)
			}
		}
		return stats
	}
	var previous string
	for _, step := range steps {
		if !t.Run(step.name, func(t *testing.T) {
			if step.edit != nil {
				step.edit()
				ancestorTestCommit(t, repo, step.name)
			}
			if previous != "" {
				check := holdPublishedStore(t, previous)
				defer check()
			}
			published := index(t, dir, "test", false, step.reused)
			fresh := t.TempDir()
			forced := index(t, fresh, "test", true, 0)
			if published.Written+published.Kept != forced.Written {
				t.Fatalf("incremental %+v, force %+v", published, forced)
			}
			entries, err := filepath.Glob(filepath.Join(fresh, "search", "*", strings.Repeat("?", 64)+".json.gz"))
			if err != nil || len(entries) != 1 {
				t.Fatalf("force entries %v: %v", entries, err)
			}
			rel, err := filepath.Rel(fresh, entries[0])
			if err != nil {
				t.Fatal(err)
			}
			read := func(root string) []byte {
				b, err := os.ReadFile(filepath.Join(root, rel))
				if err != nil {
					t.Fatal(err)
				}
				return b
			}
			if !bytes.Equal(read(dir), read(fresh)) {
				t.Fatal("persisted snapshot differs from --force")
			}
			store := strings.TrimSuffix(rel, ".json.gz") + ".sqlite"
			previous = filepath.Join(dir, store)
			comparePublishedStores(t, previous, filepath.Join(fresh, store))
		}) {
			return
		}
	}
	index(t, dir, "other-version", false, 0)
}

func TestIndexExtractionCorruptPack(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, dir := cacheTestRepo(t), t.TempDir()
	var reused int
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}
	run := func(want int) {
		t.Helper()
		_, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, dir)
		if err != nil || hit || reused != want {
			t.Fatalf("hit=%v reused=%d want=%d err=%v", hit, reused, want, err)
		}
	}
	run(0)
	files, err := filepath.Glob(filepath.Join(dir, "extraction", "*", "*.pack.gz"))
	if err != nil || len(files) != 1 {
		t.Fatalf("packs=%v err=%v", files, err)
	}
	if err := os.WriteFile(files[0], []byte("truncated"), 0600); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "new.go", "package app\nfunc Added() {}\n")
	ancestorTestCommit(t, repo, "after damage")
	run(0)
	write(t, repo, "other.go", "package app\nfunc Other() {}\n")
	ancestorTestCommit(t, repo, "after repair")
	run(2)
}

func TestIndexExtractionRejectedFramesRecapture(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, dir := cacheTestRepo(t), t.TempDir()
	var reused int
	var misses []IndexMiss
	var timings IndexTimings
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused, IndexMisses: &misses, IndexTimings: &timings}
	run := func() SnapshotHeader {
		t.Helper()
		h, hit, err := PreindexProviderSummary(t.Context(), repo, "test", opts, dir)
		if err != nil || hit {
			t.Fatalf("hit=%v err=%v", hit, err)
		}
		return h
	}
	run()
	optsKey, err := CaptureProviderCachePolicy(repo, opts)
	if err != nil {
		t.Fatal(err)
	}
	c := newIndexExtraction(t.Context(), dir, repo, repoKey(t.Context(), repo), "test", optsKey)
	c.start()
	d, ok := c.previous["app.go"]
	if !ok {
		t.Fatal("missing app.go")
	}
	// A valid envelope and checksum, but the companion cannot decode this symbol.
	d.Rows = []byte("{}\n")
	d.Digest = d.checksum(d.Input)
	c.previous["app.go"] = d
	if err := c.entry.write("extraction", c.previous); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "extra.go", "package app\nfunc Extra() {}\n")
	ancestorTestCommit(t, repo, "force retry")
	h := run()
	if reused != 0 || len(misses) != 2 || misses[0].Reason != "cached extraction rejected" || len(h.Warnings) != 1 || h.Warnings[0].Code != CacheEntryRebuiltCode {
		t.Fatalf("reused=%d misses=%v warnings=%v", reused, misses, h.Warnings)
	}
	write(t, repo, "later.go", "package app\nfunc Later() {}\n")
	ancestorTestCommit(t, repo, "after recapture")
	h = run()
	if reused != 2 || len(misses) != 1 || len(h.Warnings) != 0 {
		t.Fatalf("reused=%d misses=%v warnings=%v", reused, misses, h.Warnings)
	}
	if MeasureCache(dir).Families["extraction"] == 0 {
		t.Fatal("pack not measured")
	}
	if _, err := PruneCache(dir, CachePruneOptions{Now: time.Now().Add(48 * time.Hour), OlderThan: 24 * time.Hour}); err != nil {
		t.Fatal(err)
	}
	if f, err := c.entry.open(); err == nil {
		f.Close()
		t.Fatal("pack not pruned")
	}
}

func TestIndexExtractionLegacyCompanion(t *testing.T) {
	for _, lang := range []string{"Vue", "TypeScript", "JavaScript"} {
		c := &indexExtraction{entry: cacheEntry{root: t.TempDir()}}
		c.start()
		r := providerFileResult{path: "a", file: &FileRecord{ID: "id"}, language: lang, parsed: true}
		c.lookup(r)
		p := rustProvider{count: 1, extraction: c, pending: []providerFileResult{r}, decoder: json.NewDecoder(strings.NewReader(`[2,1] {"id":"id","language":"` + lang + `","count":0}`))}
		if err := p.files(t.Context(), func(providerFileResult) error { return nil }); err != nil {
			t.Fatal(err)
		}
		if c.next["a"].Excluded != "companion lacks Vue metadata" {
			t.Fatalf("cached incomplete %s metadata", lang)
		}
	}
}
