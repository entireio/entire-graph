package sem

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Each step starts from the previous step's index. The force build writes to
// its own directory so it can never repair state needed by the next step.
func TestIndexExtractionAcrossCommitsAndBranches(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, dir := cacheTestRepo(t), t.TempDir()
	write(t, repo, "caller.go", "package app\ntype T struct{}\nfunc Identity[T any](v T) T { return v }\nvar Hook = Target\nfunc Caller() { Target() }\n")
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
	index := func(t *testing.T, cache, version string, force bool, want int) {
		t.Helper()
		var reused int
		var misses []IndexMiss
		opts := ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: force, IndexFilesReused: &reused, IndexMisses: &misses}
		header, hit, err := PreindexProviderSummary(t.Context(), repo, version, opts, cache)
		if err != nil || hit || reused != want {
			t.Fatalf("force=%v hit=%v reused=%d want=%d err=%v", force, hit, reused, want, err)
		}
		if len(misses)+reused != header.Stats.Files {
			t.Fatalf("%d files, %d reused, misses %v", header.Stats.Files, reused, misses)
		}
		for _, m := range misses {
			if m.Path == "" || m.Reason == "" || force && m.Reason != "forced rebuild" {
				t.Fatalf("unexpected miss %+v", m)
			}
		}
	}
	for _, step := range steps {
		if !t.Run(step.name, func(t *testing.T) {
			if step.edit != nil {
				step.edit()
				ancestorTestCommit(t, repo, step.name)
			}
			index(t, dir, "test", false, step.reused)
			fresh := t.TempDir()
			index(t, fresh, "test", true, 0)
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
