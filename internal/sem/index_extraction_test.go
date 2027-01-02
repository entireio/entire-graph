package sem

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math/rand/v2"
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
			previous = compareIndexWithForce(t, dir, fresh)
		}) {
			return
		}
	}
	// Another provider version keeps every file's frames (the engine term and
	// the revisions identify them; see writeCacheEngine), but not the
	// snapshot, which records the version.
	var reused int
	header, hit, err := PreindexProviderSummary(t.Context(), repo, "other-version", ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}, dir)
	if err != nil || hit || reused == 0 || reused != header.Stats.Files {
		t.Fatalf("other provider version: hit=%v reused=%d of %d err=%v, want a miss reusing every file", hit, reused, header.Stats.Files, err)
	}
}

// A family selection owns its complete index, extraction pack and store.
// Editing a callee must relink even a caller restored from a file-local frame.
func TestRoutedIndexExtractionRelinksUnchangedCaller(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	write(t, repo, "app.go", "package app\nfunc Caller() { Target() }\n")
	write(t, repo, "stable.go", "package app\nfunc Stable() { Helper() }\nfunc Helper() {}\n")
	write(t, repo, "target.go", "package app\nfunc Target() {}\n")
	ancestorTestCommit(t, repo, "base")
	const version = "routed-index"
	var reused int
	var misses []IndexMiss
	var resolution IndexResolutionStats
	var store IndexStoreStats
	opts := ProviderSnapshotOptions{
		Profile: ProfileFull, IndexFilesReused: &reused, IndexMisses: &misses,
		IndexResolution: &resolution, IndexStore: &store,
	}
	index := func(route, cache string, force, wantHit bool, wantReuse int) ProviderSnapshot {
		t.Helper()
		t.Setenv(nextEnv, route)
		options := opts
		options.ForceRebuild = force
		snap, hit, err := PreindexProviderSnapshot(ctx, repo, version, options, cache)
		if err != nil || hit != wantHit || reused != wantReuse {
			t.Fatalf("%s force=%v hit=%v reused=%d misses=%v error=%v", route, force, hit, reused, misses, err)
		}
		return snap
	}
	index("off", dir, false, false, 0)
	index("go,rust", dir, false, false, 0)
	index("rust,go", dir, false, true, 3)
	base := index("go", dir, false, false, 0)
	var target string
	for _, s := range base.Symbols {
		if s.Name == "Target" {
			target = s.ID
		}
	}
	callsTarget := func(snap ProviderSnapshot) bool {
		for _, r := range snap.Relations {
			if r.Type == "CALLS" && strings.Contains(r.FromID, ":app.go:") && r.ToID == target {
				return true
			}
		}
		return false
	}
	if target == "" || !callsTarget(base) {
		t.Fatal("missing original cross-file call")
	}
	write(t, repo, "target.go", "package app\nfunc Renamed() {}\n")
	ancestorTestCommit(t, repo, "rename target")
	updated := index("go", dir, false, false, 2)
	if len(misses) != 1 || misses[0].Path != "target.go" || callsTarget(updated) {
		t.Fatalf("stale call or wrong extraction reused, misses=%v", misses)
	}
	if resolution.ResolutionFallback || resolution.FilesResolved != 2 {
		t.Fatalf("expected the caller and renamed target to relink, got %+v", resolution)
	}
	if store.Mode != "incremental" || store.Kept == 0 {
		t.Fatalf("expected reused store rows, got %+v", store)
	}
	fresh := t.TempDir()
	index("go", fresh, true, false, 0)
	compareIndexWithForce(t, dir, fresh)
	checkRoutedIndexReplay(t, repo, dir, version, updated.Header)
}

// The reader's source never changes. Only a change to the inferred field
// type should invalidate its links on the Python family route.
func TestIndexPythonFieldProviderEdit(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, route := range []string{"off", "python", "all"} {
		t.Run(route, func(t *testing.T) {
			t.Setenv(nextEnv, route)
			repo, dir := cacheTestRepo(t), t.TempDir()
			// Keep only the two Python files in the index.
			if err := os.Remove(filepath.Join(repo, "app.go")); err != nil {
				t.Fatal(err)
			}
			const version = "python-fields"
			write(t, repo, "reader.py", "from model import Box\n\ndef read(box: Box): return box.item.title\n")
			for i, step := range []struct {
				kind, result string
				resolved     int
			}{
				{"Item", "1", 2}, {"Other", "1", 2}, {"Other", "2", 1},
			} {
				write(t, repo, "model.py", fmt.Sprintf(`class Item:
    title = 1
class Other:
    title = 2
class Box:
    def __init__(self):
        self.item = %s()
    def count(self):
        return %s
`, step.kind, step.result))
				ancestorTestCommit(t, repo, step.kind+step.result)
				var reused int
				var stats IndexResolutionStats
				snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, ProviderSnapshotOptions{
					Profile: ProfileFull, IndexFilesReused: &reused, IndexResolution: &stats,
				}, dir)
				if err != nil || hit || i > 0 && reused != 1 {
					t.Fatalf("step %d hit=%v reused=%d err=%v", i, hit, reused, err)
				}
				var targets []string
				for _, r := range snap.Relations {
					if r.Type == "READS_FIELD" && strings.HasSuffix(r.FromID, ":read") && strings.HasSuffix(r.ToID, ".title") {
						targets = append(targets, r.ToID)
					}
				}
				if len(targets) != 1 || !strings.HasSuffix(targets[0], ":field:"+step.kind+".title") {
					t.Fatalf("step %d targets=%v", i, targets)
				}
				if route != "off" && i > 0 && (stats.ResolutionFallback || stats.FilesResolved != step.resolved) {
					t.Fatalf("step %d resolution=%+v", i, stats)
				}
				checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
			}
		})
	}
}

// A module with no fields can change the receiver in an unchanged reader.
// Keep both imports and the width of the alias fixed across the edit.
func TestIndexPythonFieldlessAliasEdit(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, route := range []string{"off", "python", "all"} {
		t.Run(route, func(t *testing.T) {
			t.Setenv(nextEnv, route)
			repo, dir := cacheTestRepo(t), t.TempDir()
			const version = "python-alias"
			write(t, repo, "typeset.py", "class Item: title = 1\nclass Peer: title = 2\n")
			write(t, repo, "reader.py", "from factory import Current\ndef see(): return Current.title\n")
			for _, name := range []string{"Item", "Peer"} {
				write(t, repo, "factory.py", "from typeset import Item, Peer\nCurrent = "+name+"\n")
				ancestorTestCommit(t, repo, name)
				snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, ProviderSnapshotOptions{
					Profile: ProfileFull,
				}, dir)
				if err != nil || hit {
					t.Fatalf("alias %s hit=%v err=%v", name, hit, err)
				}
				var targets []string
				for _, r := range snap.Relations {
					if r.Type == "READS_FIELD" && strings.HasSuffix(r.FromID, ":see") {
						targets = append(targets, r.ToID)
					}
				}
				if len(targets) != 1 || !strings.HasSuffix(targets[0], ":field:"+name+".title") {
					t.Fatalf("alias %s targets=%v", name, targets)
				}
				checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
			}
		})
	}
}

// The search index sorts relations. Replay restores the original provider
// order and interleaves each file with its symbols before writing edges.
func checkRoutedIndexReplay(t *testing.T, repo, dir, version string, header SnapshotHeader) {
	t.Helper()
	ctx := t.Context()
	request := ProviderSnapshotOptions{Profile: ProfileFull}
	tx, err := BeginProviderRecordsCache(ctx, repo, version, header.Commit, header.Tree, "snapshot", dir, request)
	if err != nil {
		t.Fatal(err)
	}
	var got, want bytes.Buffer
	hit, err := tx.ReplayIndex(json.NewEncoder(&got).Encode)
	if err != nil || !hit {
		t.Fatalf("updated index replay hit=%v err=%v", hit, err)
	}
	if err := StreamSnapshot(ctx, repo, version, request, json.NewEncoder(&want).Encode); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got.Bytes(), want.Bytes()) {
		t.Fatalf("updated index replay differs from fresh output\ngot %s\nwant %s", got.Bytes(), want.Bytes())
	}
}

func TestRoutedIndexResolutionNegativeLookup(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "all")
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	// app.go contains a call to Beta. Its unrelated fragment should survive
	// both edits, including publication of the first updated pack.
	write(t, repo, "caller.go", "package app\nfunc Caller() { Missing() }\n")
	write(t, repo, "defs.go", "package app\nfunc Another() {}\n")
	ancestorTestCommit(t, repo, "no target")
	const version = "routed-negative"
	var resolution IndexResolutionStats
	var reused int
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused, IndexResolution: &resolution}
	index := func(wantTarget bool) ProviderSnapshot {
		t.Helper()
		snap, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir)
		if err != nil || hit {
			t.Fatalf("hit=%v err=%v", hit, err)
		}
		bound := false
		for _, edge := range snap.Relations {
			if edge.Type == "CALLS" && strings.Contains(edge.FromID, ":caller.go:") && strings.Contains(edge.ToID, ":defs.go:") && strings.HasSuffix(edge.ToID, ":Missing") {
				bound = true
			}
		}
		if bound != wantTarget {
			t.Fatalf("Missing bound=%v, want %v", bound, wantTarget)
		}
		return snap
	}
	index(false)
	write(t, repo, "defs.go", "package app\nfunc Another() {}\nfunc Missing() {}\n")
	ancestorTestCommit(t, repo, "satisfy negative lookup")
	snap := index(true)
	if reused != 2 || resolution.ResolutionFallback || resolution.FilesResolved != 2 {
		t.Fatalf("expected to relink only caller.go and defs.go, reused=%d resolution=%+v", reused, resolution)
	}
	checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
	write(t, repo, "defs.go", "package app\nfunc Another() { println(1) }\nfunc Missing() {}\n")
	ancestorTestCommit(t, repo, "unrelated body change")
	snap = index(true)
	if reused != 2 || resolution.ResolutionFallback || resolution.FilesResolved != 1 {
		t.Fatalf("expected both unaffected files to reuse resolution, reused=%d resolution=%+v", reused, resolution)
	}
	checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
}

// The impl and both candidate types stay unchanged. Only the sibling
// re-export tells us which Calls owns drive and receives self.other().
func TestIndexRustImplFollowsSiblingReexport(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	for _, route := range []string{"off", "rust", "all"} {
		t.Run(route, func(t *testing.T) {
			t.Setenv(nextEnv, route)
			repo, dir := cacheTestRepo(t), t.TempDir()
			git(t, repo, "rm", "app.go")
			write(t, repo, "src/lib.rs", "pub mod a; pub mod b; pub mod export; pub mod actions;\n")
			for _, module := range []string{"a", "b"} {
				write(t, repo, "src/"+module+".rs", `pub struct Calls;
impl Calls { pub fn other(&self) {} }
`)
			}
			write(t, repo, "src/actions.rs", `use crate::export::Calls;
impl Calls { pub fn drive(&self) { self.other(); } }
`)
			const version = "rust-impl-reexport"
			var reused int
			opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}
			for i, module := range []string{"a", "b"} {
				write(t, repo, "src/export.rs", "pub use crate::"+module+"::Calls;\n")
				ancestorTestCommit(t, repo, "export "+module)
				snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
				if err != nil || hit || (i > 0 && reused != 4) {
					t.Fatalf("export=%s hit=%v reused=%d err=%v", module, hit, reused, err)
				}
				const drive = ":src/actions.rs:method:Calls.drive"
				var owners, calls []string
				for _, edge := range snap.Relations {
					if edge.Type == "CONTAINS" && strings.HasSuffix(edge.ToID, drive) {
						owners = append(owners, edge.FromID)
					}
					if edge.Type == "CALLS" && strings.HasSuffix(edge.FromID, drive) {
						calls = append(calls, edge.ToID)
					}
				}
				target := ":src/" + module + ".rs:"
				if len(owners) != 1 || !strings.HasSuffix(owners[0], target+"struct:Calls") ||
					len(calls) != 1 || !strings.HasSuffix(calls[0], target+"method:Calls.other") {
					t.Fatalf("export=%s drive owners=%v calls=%v", module, owners, calls)
				}
				checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
			}
		})
	}
}

// The caller, the macro producer and the method owner must be separate:
// an edit always relinks its own file. Only a reader of the changed spelling
// should relink with it. The declaration can also survive in a second file.
func TestRoutedIndexRustLocalMacroRename(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	for _, workers := range []int{1, 8} {
		t.Run(fmt.Sprintf("workers-%d", workers), func(t *testing.T) {
			t.Setenv(nextEnv, "rust")
			repo, dir := cacheTestRepo(t), t.TempDir()
			git(t, repo, "rm", "app.go")
			write(t, repo, "src/lib.rs", `pub struct Cup {}
impl Cup { pub fn make() -> Cup { Cup {} } pub fn sip(&self) {} }
pub mod client;
pub mod extra;
`)
			write(t, repo, "src/client.rs", `use crate::Cup;
pub fn test_it() { dbg!(Cup::make().sip()); }
`)
			const version = "routed-rust-macro"
			const local = "pub fn spare() { macro_rules! dbg { () => {} } }\n"
			for i, step := range []struct {
				label, path, source string
				resolved            int
			}{
				{"baseline", "extra", "pub fn spare() { macro_rules! xyz { () => {} } }\n", 3},
				{"rename to dbg", "extra", local, 2},
				{"same name new body", "extra", "pub fn spare() { macro_rules! dbg { () => {} } let _ = 1; }\n", 1},
				{"rename from dbg", "extra", "pub fn spare() { macro_rules! xyz { () => {} } let _ = 1; }\n", 2},
				{"remove unrelated macro", "extra", "pub fn spare() { let _ = 1; }\n", 1},
				{"plain body edit", "extra", "pub fn spare() { let _ = 2; }\n", 1},
				{"second file", "other", "fn other() { macro_rules! dbg { () => {} } }\n", 4},
				// The other definition also contains the spelling dbg.
				{"two definitions", "extra", local, 3},
				{"delete first", "extra", "", 3},
				{"delete last", "other", "", 2},
			} {
				path := "src/" + step.path + ".rs"
				if step.source == "" {
					git(t, repo, "rm", path)
				} else {
					write(t, repo, path, step.source)
				}
				ancestorTestCommit(t, repo, step.label)
				var stats IndexResolutionStats
				opts := ProviderSnapshotOptions{Profile: ProfileFull, Workers: workers, IndexResolution: &stats}
				snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
				if err != nil || hit || stats.ResolutionFallback != (i == 0) || stats.FilesResolved != step.resolved {
					t.Fatalf("%s hit=%v resolution=%+v err=%v", step.label, hit, stats, err)
				}
				// A sibling's block-local macro cannot shadow the prelude.
				calls := map[string]int{}
				for _, edge := range snap.Relations {
					if edge.Type == "CALLS" && strings.HasSuffix(edge.FromID, ":src/client.rs:function:test_it") {
						calls[edge.ToID[strings.LastIndexByte(edge.ToID, ':')+1:]]++
					}
				}
				if calls["Cup.make"] != 1 || calls["Cup.sip"] != 1 {
					t.Fatalf("%s calls=%v", step.label, calls)
				}
				fresh := t.TempDir()
				opts.ForceRebuild = true
				if _, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, fresh); err != nil || hit {
					t.Fatalf("%s fresh hit=%v err=%v", step.label, hit, err)
				}
				compareIndexWithForce(t, dir, fresh)
				checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
			}
		})
	}
}

// Each edit changes an answer consumed outside the edited file. Compare the
// replayed bytes with a new walk and require the named answer to actually
// change, so a pair of empty results cannot pass the audit.
func TestRoutedIndexRepositoryReads(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "all")
	t.Setenv(searchStoreEnv, "1")
	const version = "repository-reads"
	for _, tc := range []struct {
		name, reader, source, producer, before, after, relation string
		support                                                 map[string]string
	}{
		{"go test subject", "read_test.go", "package p\nfunc TestPour() {}", "def.go",
			"package p\nfunc Empty() {}", "package p\nfunc Pour() {}", "TESTS", nil},
		{"rust negative lookup", "src/lib.rs", "mod item; use item::pour; pub fn read() { pour(); }", "src/item.rs",
			"pub fn empty() {}", "pub fn pour() {}", "CALLS", nil},
		{"go signature", "read.go", "package p\nfunc Read(c Cup) Cup { return c }", "def.go",
			"package p\ntype Mug struct{}", "package p\ntype Cup struct{}", "PARAM_TYPE", nil},
		{"rust result", "src/lib.rs", "mod item; use item::Cup; pub fn read() -> Cup { loop {} }", "src/item.rs",
			"pub struct Mug;", "pub struct Cup;", "RETURNS_TYPE", nil},
		{"go package initializer", "read.go", "package p\nfunc Read() { client.Run() }", "make.go",
			"package p\nfunc Make() *A { return &A{} }", "package p\nfunc Make() *B { return &B{} }", "CALLS",
			map[string]string{"types.go": "package p\ntype A struct{}\ntype B struct{}\nfunc (*A) Run() {}\nfunc (*B) Run() {}\nvar client = Make()"}},
		{"go method set", "read.go", "package p\nfunc Read(c Cup) { c.Pour() }", "def.go",
			"package p\ntype Cup struct{}", "package p\ntype Cup struct{}\nfunc (Cup) Pour() {}", "CALLS", nil},
		{"go package constant", "read_test.go", "package p\nfunc Read() int { return Size }", "def_test.go",
			"package p_test\nconst Size = 1", "package p\nconst Size = 1", "READS_FIELD", nil},
		{"rust field", "src/lib.rs", "mod item; use item::Cup; pub fn read(c: Cup) -> i32 { c.size }", "src/item.rs",
			"pub struct Cup { pub width: i32 }", "pub struct Cup { pub size: i32 }", "READS_FIELD", nil},
		{"go field", "read.go", "package p\nfunc Read(c Cup) int { return c.Size }", "def.go",
			"package p\ntype Cup struct{ Width int }", "package p\ntype Cup struct{ Size int }", "READS_FIELD", nil},
		{"go module root", "read.go", "package p\nimport _ \"local/app/cups\"", "go.mod",
			"module local/app", "module local/other", "IMPORTS", map[string]string{"cups/def.go": "package cups"}},
		{"go registration", "read.go", "package p\nimport \"net/http\"\nfunc serve(http.ResponseWriter, *http.Request) {}", "register.go",
			"package p\nimport \"net/http\"\nfunc Register() { http.HandleFunc(\"/tea\", serve) }",
			"package p\nimport \"net/http\"\nfunc Register() { http.HandleFunc(\"/water\", serve) }", "HANDLES_ROUTE", nil},
		{"go handled literal", "read.go", "package p\nfunc Read() { get(\"/tea\") }", "register.go",
			"package p\nimport \"net/http\"\nfunc serve(http.ResponseWriter, *http.Request) {}\nfunc Register() { http.HandleFunc(\"/tea\", serve) }",
			"package p\nimport \"net/http\"\nfunc serve(http.ResponseWriter, *http.Request) {}\nfunc Register() { http.HandleFunc(\"/water\", serve) }", "HANDLES_ROUTE", nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo, dir := cacheTestRepo(t), t.TempDir()
			git(t, repo, "rm", "app.go")
			write(t, repo, tc.reader, tc.source+"\n")
			for path, body := range tc.support {
				write(t, repo, path, body+"\n")
			}
			var previous string
			for i, body := range []string{tc.before, tc.after} {
				write(t, repo, tc.producer, body+"\n")
				ancestorTestCommit(t, repo, fmt.Sprintf("step %d", i))
				var reused int
				opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}
				snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
				if err != nil || hit || i > 0 && reused == 0 {
					t.Fatalf("step=%d hit=%v reused=%d err=%v", i, hit, reused, err)
				}
				var targets []string
				for _, r := range snap.Relations {
					if r.Type == tc.relation && strings.Contains(r.FromID+":", ":"+tc.reader+":") {
						targets = append(targets, r.ToID)
					}
				}
				current := strings.Join(targets, "\n")
				if i > 0 {
					checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
					if current == previous {
						t.Fatalf("unchanged %s targets %q", tc.relation, targets)
					}
				}
				previous = current
			}
		})
	}
}

// A Bash script lookup depends on the entire path, including punctuation.
// Deletion invalidates the positive lookup, recreation the negative one.
func TestRoutedIndexBashPythonScriptReappears(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "all")
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	git(t, repo, "rm", "app.go")
	const version = "routed-script"
	const path = "tools/run-check.py"
	write(t, repo, "runner.sh", "#!/bin/bash\npython3 "+path+"\n")
	key := repoKey(ctx, repo)
	from, to := fileID(key, "runner.sh"), fileID(key, path)
	var reused int
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}
	index := func(step string, wantReuse, wantCalls int) {
		t.Helper()
		ancestorTestCommit(t, repo, step)
		snap, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir)
		if err != nil || hit || reused != wantReuse {
			t.Fatalf("%s hit=%v reused=%d want=%d err=%v", step, hit, reused, wantReuse, err)
		}
		calls := 0
		for _, edge := range snap.Relations {
			if edge.Type == "CALLS" && edge.FromID == from && edge.ToID == to {
				calls++
			}
		}
		if calls != wantCalls {
			t.Fatalf("%s got %d calls from runner.sh to %s, want %d", step, calls, path, wantCalls)
		}
		checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
	}
	write(t, repo, path, "def main():\n    pass\n")
	index("present", 0, 1)
	git(t, repo, "rm", path)
	index("removed", 1, 0)
	// Keep the restored tree distinct so the first snapshot cannot satisfy it.
	write(t, repo, path, "def main():\n    return 0\n")
	index("restored", 1, 1)
}

func TestRoutedIndexResolutionMissingFragment(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "go")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	const version = "routed-missing"
	var resolution IndexResolutionStats
	var reused int
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused, IndexResolution: &resolution}
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || hit {
		t.Fatalf("base hit=%v err=%v", hit, err)
	}
	policy, err := CaptureProviderCachePolicy(repo, opts)
	if err != nil {
		t.Fatal(err)
	}
	c := newIndexExtraction(ctx, dir, repo, repoKey(ctx, repo), policy)
	c.start()
	defer c.fragments.close()
	file := c.previous["app.go"]
	if err := c.fragments.load(&file); err != nil {
		t.Fatal(err)
	}
	if file.resolutionSize() == 0 || len(file.Facts) == 0 {
		t.Fatal("missing initial full-profile frames")
	}
	file.Resolution, file.span = nil, nil
	file.Digest = file.checksum(file.Input)
	c.previous["app.go"] = file
	if err := c.writePack(c.previous); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "more.go", "package app\nfunc More() { Alpha() }\n")
	ancestorTestCommit(t, repo, "missing fragment")
	snap, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir)
	if err != nil || hit || reused != 1 || resolution.FilesResolved != 2 {
		t.Fatalf("expected local extraction reuse and fresh resolution, hit=%v reused=%d resolution=%+v err=%v", hit, reused, resolution, err)
	}
	checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
}

func TestRoutedIndexResolutionInvalidationKeepsFacts(t *testing.T) {
	for _, payload := range []string{"null", "[]", "{bad}", "{\n}", `{"over":"budget"}`} {
		saved := declarationFrames{Input: "input", Rows: []byte("saved"), Facts: []byte("{}"), Resolution: []byte("{}")}
		size := 32
		if payload == `{"over":"budget"}` {
			size = maxExtractionBytes
		}
		c := indexExtraction{routedProfile: ProfileFull, size: size, next: map[string]declarationFrames{"a": saved}}
		c.addResolution("a", []byte(payload))
		got := c.next["a"]
		if got.Excluded != "" || len(got.Resolution) != 0 || c.size != size-len(saved.Resolution) ||
			!bytes.Equal(got.Rows, saved.Rows) || !bytes.Equal(got.Facts, saved.Facts) || got.Digest != got.checksum(got.Input) {
			t.Fatalf("payload=%q invalid replacement %+v size=%d", payload, got, c.size)
		}
	}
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
	files, err := filepath.Glob(filepath.Join(dir, "extraction", "*", "*.pack"))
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
	c := newIndexExtraction(t.Context(), dir, repo, repoKey(t.Context(), repo), optsKey)
	c.start()
	defer c.fragments.close()
	d, ok := c.previous["app.go"]
	if !ok {
		t.Fatal("missing app.go")
	}
	// A valid envelope and checksum, but the companion cannot decode this symbol.
	if err := c.fragments.load(&d); err != nil {
		t.Fatal(err)
	}
	d.span, d.rows, d.facts = nil, nil, nil
	d.Rows = []byte("{}\n")
	d.Digest = d.checksum(d.Input)
	c.previous["app.go"] = d
	if err := c.writePack(c.previous); err != nil {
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
	if _, err := PruneCache(t.Context(), dir, CachePruneOptions{Now: time.Now().Add(48 * time.Hour), OlderThan: 24 * time.Hour}); err != nil {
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

func compareIndexWithForce(t *testing.T, dir, fresh string) string {
	t.Helper()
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
	previous := filepath.Join(dir, store)
	comparePublishedStores(t, previous, filepath.Join(fresh, store))
	return previous
}

// Repeatable random walks with forced builds isolated from the next step.
func TestIndexResolutionAcrossCommits(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	for _, seed := range []uint64{17, 93} {
		t.Run(fmt.Sprint(seed), func(t *testing.T) {
			rng := rand.New(rand.NewPCG(seed, 3590))
			repo, dir := cacheTestRepo(t), t.TempDir()
			write(t, repo, "caller.go", "package app\nfunc Use(){ Missing() }\n")
			write(t, repo, "caller.rs", "fn caller(){ pending(); }\n")
			write(t, repo, "defs.go", "package app\nfunc Spare() {}\n")
			write(t, repo, "defs.rs", "fn spare() {}\n")
			write(t, repo, "readme.md", "# Example\n\nSee `Missing` and `pending`.\n")
			write(t, repo, "stable.py", "def helper(): return 42\ndef caller(): return helper()\n")
			var relations []RelationRecord
			checkBinding := func(caller, target string, want bool) {
				t.Helper()
				for _, r := range relations {
					if r.Type == "CALLS" && strings.Contains(r.FromID, ":"+caller+":") && strings.HasSuffix(r.ToID, ":"+target) {
						if !want {
							t.Fatalf("unexpected binding %+v", r)
						}
						return
					}
				}
				if want {
					t.Fatalf("no binding from %s to %s", caller, target)
				}
			}
			step := func(msg string, fallback bool) IndexResolutionStats {
				t.Helper()
				ancestorTestCommit(t, repo, msg)
				fresh := t.TempDir()
				var stats IndexResolutionStats
				for _, force := range []bool{false, true} {
					cache := dir
					var result IndexResolutionStats
					if force {
						cache = fresh
					}
					opts := ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: force, IndexResolution: &result}
					snapshot, hit, err := PreindexProviderSnapshot(t.Context(), repo, "resolution", opts, cache)
					h := snapshot.Header
					if !force {
						relations = snapshot.Relations
					}
					if err != nil || hit {
						t.Fatalf("%s: force=%t hit=%t err=%v", msg, force, hit, err)
					}
					if result.ResolutionFallback != (force || fallback) || (result.ResolutionFallback && result.FilesResolved != h.Stats.ParsedFiles) {
						t.Fatalf("%s: force=%t stats=%+v parsed=%d", msg, force, result, h.Stats.ParsedFiles)
					}
					if !force {
						stats = result
					}
				}
				compareIndexWithForce(t, dir, fresh)
				return stats
			}
			step("base", true)
			checkBinding("caller.go", "Missing", false)
			checkBinding("caller.rs", "pending", false)
			write(t, repo, "defs.go", "package app\nfunc Spare() { println(3) }\n")
			if s := step("body edit", false); s.FilesResolved != 1 {
				t.Fatalf("unexpected scope %+v", s)
			}
			write(t, repo, "defs.go", "package app\nfunc Spare() {}\nfunc Missing() {}\n")
			if s := step("negative lookup becomes a match", false); s.FilesResolved != 3 {
				t.Fatalf("expected edited file, caller and Markdown reference: %+v", s)
			}
			write(t, repo, "defs.rs", "fn spare() {}\nfn pending() {}\n")
			if s := step("Rust negative lookup becomes a match", false); s.FilesResolved != 3 {
				t.Fatalf("expected edited file, caller and Markdown reference: %+v", s)
			}
			checkBinding("caller.go", "Missing", true)
			checkBinding("caller.rs", "pending", true)
			write(t, repo, "defs.go", "package app\nfunc Spare() {}\nfunc Missing() {}\nfunc Missing(n int) {}\n")
			step("overloaded name becomes ambiguous", false)
			write(t, repo, "other.rs", "fn pending() {}\n")
			step("new declaration makes Rust reference ambiguous", false)
			checkBinding("caller.rs", "pending", false)
			git(t, repo, "mv", "other.rs", "a.rs")
			step("rename before caller", false)
			git(t, repo, "rm", "a.rs")
			write(t, repo, "defs.rs", "fn pending() {}\n")
			step("remove ambiguous declaration", false)
			checkBinding("caller.rs", "pending", true)
			git(t, repo, "checkout", "-b", "alternate", "HEAD~3")
			write(t, repo, "new.rs", "fn branch_only() {}\n")
			step("branch switch", false)
			checkBinding("caller.rs", "pending", true)
			write(t, repo, "addition.go", "package app\nfunc BrandNew() {}\n")
			if s := step("unrelated declaration in same package", false); s.FilesResolved != 1 {
				t.Fatalf("unexpected unrelated invalidation %+v", s)
			}
			for i := range 8 {
				path := []string{"defs.go", "defs.rs", "caller.go", "caller.rs"}[rng.IntN(4)]
				name := []string{"Missing", "pending", "Other"}[rng.IntN(3)]
				body := fmt.Sprintf("func %s(){ %s() }", name, []string{"Missing", "pending", "Spare"}[rng.IntN(3)])
				if strings.HasSuffix(path, ".go") {
					body = "package app\n" + body
				} else {
					body = strings.Replace(body, "func ", "fn ", 1) + "\n"
				}
				write(t, repo, path, fmt.Sprintf("%s // edit %d\n", body, i))
				step(fmt.Sprintf("random %d %s", i, path), false)
			}
			write(t, repo, "unknown.py", "def untracked(): pass\n")
			step("unsupported addition", true)
			write(t, repo, "readme.md", "# Example\n\nSee `pending`.\n")
			step("Markdown changes require full resolution", true)
			write(t, repo, "unknown.py", "def renamed(): pass\n")
			step("unsupported edit", true)
			git(t, repo, "rm", "unknown.py")
			// Avoid an exact tree hit when switching back to the supported languages.
			write(t, repo, "defs.rs", "fn last() {}\n")
			step("unsupported removal", true)
			write(t, repo, "types.go", "package app\ntype A struct{}\ntype B struct{}\nfunc (a *A) Run() {}\nfunc (b *B) Run() {}\n")
			write(t, repo, "global.go", "package app\nvar client = Make()\n")
			write(t, repo, "use.go", "package app\nfunc UseClient(){ client.Run() }\n")
			write(t, repo, "factory.go", "package app\nfunc Make() *A {return &A{}}\n")
			step("global receiver", false)
			checkBinding("use.go", "A.Run", true)
			write(t, repo, "factory.go", "package app\nfunc Make() *B {return &B{}}\n")
			step("change factory result", false)
			checkBinding("use.go", "B.Run", true)
			checkBinding("use.go", "A.Run", false)
			write(t, repo, "types.go", "package app\ntype A struct{}\n\ntype B struct{}\nfunc (a *A) Run() {}\nfunc (b *B) Run() {}\n")
			if s := step("shift type and method positions", false); s.FilesResolved > 5 {
				t.Fatalf("unrelated files invalidated: %+v", s)
			}
		})
	}
}

// A project file is configuration, not source: an autoload in it binds
// GDScript calls without a parsed file changing. Editing it must re-resolve,
// so the incremental index equals a forced rebuild at every step.
func TestIndexResolutionFollowsGodotProjectFile(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	repo, dir := cacheTestRepo(t), t.TempDir()
	write(t, repo, "game/main.gd", "extends Node\nfunc run():\n\tGameState.save()\n")
	write(t, repo, "game/state.gd", "extends Node\nfunc save():\n\tpass\n")
	write(t, repo, "game/other.gd", "extends Node\nfunc save():\n\tpass\n")
	autoload := func(entry string) {
		write(t, repo, "game/project.godot", "config_version=5\n\n[autoload]\n\n"+entry+"\n")
	}
	step := func(msg, target string) {
		t.Helper()
		ancestorTestCommit(t, repo, msg)
		fresh := t.TempDir()
		for _, force := range []bool{false, true} {
			cache := dir
			if force {
				cache = fresh
			}
			var stats IndexResolutionStats
			opts := ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: force, IndexResolution: &stats}
			snapshot, hit, err := PreindexProviderSnapshot(t.Context(), repo, "resolution", opts, cache)
			if err != nil || hit {
				t.Fatalf("%s: force=%t hit=%t err=%v", msg, force, hit, err)
			}
			if !stats.ResolutionFallback {
				t.Fatalf("%s: force=%t stats=%+v", msg, force, stats)
			}
			var got []string
			for _, r := range snapshot.Relations {
				if r.Type == "CALLS" && strings.Contains(r.FromID, ":game/main.gd:") {
					got = append(got, r.ToID)
				}
			}
			if len(got) > 1 || (target == "") != (len(got) == 0) || target != "" && !strings.Contains(got[0], ":"+target+":") {
				t.Fatalf("%s: force=%t calls from main.gd %v, want %q", msg, force, got, target)
			}
		}
		compareIndexWithForce(t, dir, fresh)
	}
	autoload(`GameState="*res://state.gd"`)
	step("base", "game/state.gd")
	autoload(`GameState="*res://other.gd"`)
	step("autoload retargeted", "game/other.gd")
	autoload(`GameState="res://other.gd"`)
	step("singleton disabled", "")
	// A comment keeps the tree distinct from the base commit's.
	autoload("; enabled again\n" + `GameState="*res://state.gd"`)
	step("singleton enabled", "game/state.gd")
	git(t, repo, "rm", "-q", "game/project.godot")
	step("project file removed", "")
}

func TestIndexResolutionMissingFragment(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, dir := cacheTestRepo(t), t.TempDir()
	t.Setenv(searchStoreEnv, "1")
	var stats IndexResolutionStats
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexResolution: &stats}
	run := func() {
		t.Helper()
		_, hit, err := PreindexProviderSummary(t.Context(), repo, "missing", opts, dir)
		if err != nil || hit {
			t.Fatalf("hit=%v err=%v", hit, err)
		}
	}
	run()
	policy, err := CaptureProviderCachePolicy(repo, opts)
	if err != nil {
		t.Fatal(err)
	}
	c := newIndexExtraction(t.Context(), dir, repo, repoKey(t.Context(), repo), policy)
	c.start()
	defer c.fragments.close()
	d := c.previous["app.go"]
	if len(d.Resolution) == 0 {
		t.Fatal("no captured resolution")
	}
	d.Resolution = nil
	d.Digest = d.checksum(d.Input)
	c.previous["app.go"] = d
	if err := c.writePack(c.previous); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "more.go", "package app\nfunc More(){ Alpha() }\n")
	ancestorTestCommit(t, repo, "missing resolution")
	run()
	if !stats.ResolutionFallback || stats.FilesResolved != 2 {
		t.Fatalf("missing resolution must invalidate all files: %+v", stats)
	}
	fresh := t.TempDir()
	opts.ForceRebuild = true
	if _, _, err := PreindexProviderSummary(t.Context(), repo, "missing", opts, fresh); err != nil {
		t.Fatal(err)
	}
	compareIndexWithForce(t, dir, fresh)
}

// A large preindex uses the same JSON envelope and row bytes as the
// ordinary cache. Include HTML-sensitive characters and a short final run.
func TestIndexBatchedEncoding(t *testing.T) {
	cache := cachedSearchSnapshot{encodeContext: t.Context(), CacheVersion: "test"}
	for i := range 4131 {
		if i%2 == 0 {
			cache.Snapshot.Symbols = append(cache.Snapshot.Symbols, SymbolRecord{ID: fmt.Sprint(i), Signature: "List<T> & ok"})
		}
		cache.Snapshot.Relations = append(cache.Snapshot.Relations, RelationRecord{FromID: fmt.Sprint(i), ToID: "<callee>&", Type: "CALLS", Evidence: []Evidence{{Detail: "func(a < b)\nλ"}}})
	}
	var ordinary, batched bytes.Buffer
	if err := encodeCacheValue(&ordinary, cache); err != nil {
		t.Fatal(err)
	}
	if err := encodePersistedCacheValue(&batched, cache); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(ordinary.Bytes(), batched.Bytes()) {
		t.Fatalf("batched JSON diverged (%d vs %d bytes)", batched.Len(), ordinary.Len())
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	cache.encodeContext = ctx
	if err := encodePersistedCacheValue(&batched, cache); !errors.Is(err, context.Canceled) {
		t.Fatalf("canceled encoding: %v", err)
	}
}

func TestIndexReadersKeepOversizeMetadata(t *testing.T) {
	repo := cacheTestRepo(t)
	for i := range 510 {
		write(t, repo, fmt.Sprintf("p%03d.go", i), "package app\n")
	}
	write(t, repo, "z.go", strings.Repeat("package app\n", 20))
	ancestorTestCommit(t, repo, "two batches")
	sc, err := openSource(t.Context(), repo, "HEAD", sourceOptions{indexReaders: 2, maxReadBytes: 128})
	if err != nil {
		t.Fatal(err)
	}
	defer sc.close()
	if len(sc.paths) != 512 || sc.paths[511] != "z.go" {
		t.Fatalf("unexpected inventory: %d", len(sc.paths))
	}
	for _, p := range []string{"p000.go", "p001.go"} {
		if got, ok := sc.read(p); !ok || got != "package app\n" {
			t.Fatalf("read %s=%q", p, got)
		}
	}
	if _, ok := sc.read("z.go"); ok {
		t.Fatal("oversized body returned")
	}
	if meta, ok := sc.oversize("z.go"); !ok || meta.Bytes != 240 || meta.Lines != 20 || meta.Hash == "" {
		t.Fatalf("missing oversize metadata: %+v", meta)
	}
}

func TestIndexResolutionOverflowExcludesWholeFile(t *testing.T) {
	for _, data := range []string{"null", "larger than remaining space"} {
		c := indexExtraction{size: maxExtractionBytes - 1, next: map[string]declarationFrames{"a": {Input: "input", Rows: []byte("saved"), Facts: []byte("{}")}}}
		c.addResolution("a", []byte(data))
		got := c.next["a"]
		if got.Input != "input" || got.Excluded == "" || got.Rows != nil || c.size != maxExtractionBytes-8 {
			t.Fatalf("retained partial fragment: %+v size=%d", got, c.size)
		}
	}
}

func TestIndexResolutionPackageTarget(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	repo, dir := cacheTestRepo(t), t.TempDir()
	write(t, repo, "go.mod", "module example.com/m\n")
	write(t, repo, "main.go", "package app\nimport _ \"example.com/m/pkg\"\n")
	write(t, repo, "pkg/b.go", "package pkg\n")
	write(t, repo, "Cargo.toml", "[package]\nname = \"example\"\nversion = \"0.1.0\"\n")
	write(t, repo, "src/main.rs", "pub fn foo() {}\n")
	write(t, repo, "src/consumer.rs", "use crate::foo;\nfn run(){foo();}\n")
	step := func(msg, target, rustTarget string, cold bool) {
		t.Helper()
		ancestorTestCommit(t, repo, msg)
		fresh := t.TempDir()
		var stats IndexResolutionStats
		opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexResolution: &stats}
		snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, "packages", opts, dir)
		if err != nil || hit || stats.ResolutionFallback != cold {
			t.Fatalf("%s hit=%v stats=%+v err=%v", msg, hit, stats, err)
		}
		var got, rustGot string
		for _, r := range snap.Relations {
			if r.Type == "IMPORTS" && strings.HasSuffix(r.FromID, ":file:src/consumer.rs") {
				rustGot = r.ToID
			}
			if r.Type == "IMPORTS" && strings.HasSuffix(r.FromID, ":file:main.go") {
				got = r.ToID
			}
		}
		if !strings.HasSuffix(rustGot, ":file:src/"+rustTarget) {
			t.Fatalf("%s Rust import target=%q, want %s", msg, rustGot, rustTarget)
		}
		if !strings.HasSuffix(got, ":file:pkg/"+target) {
			t.Fatalf("%s import target=%q, want %s", msg, got, target)
		}
		opts.ForceRebuild = true
		if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "packages", opts, fresh); err != nil {
			t.Fatal(err)
		}
		compareIndexWithForce(t, dir, fresh)
	}
	step("base", "b.go", "main.rs", true)
	write(t, repo, "src/lib.rs", " \n")
	step("empty Rust library becomes crate root", "b.go", "lib.rs", false)
	write(t, repo, "pkg/a.go", "package pkg\n")
	step("earlier package member", "a.go", "lib.rs", false)
	git(t, repo, "rm", "pkg/a.go")
	write(t, repo, "pkg/aaa_test.go", "package pkg\n")
	step("prefer non-test member", "b.go", "lib.rs", false)
	git(t, repo, "rm", "src/lib.rs")
	step("remove library", "b.go", "main.rs", false)
}

// Interrupt before the companion sends its final declaration stream. Only
// completed, diagnostic-free files may survive the interrupted attempt.
func TestInterruptedIndexResume(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	repo := cacheTestRepo(t)
	for i := range 15 {
		write(t, repo, fmt.Sprintf("f%02d.go", i), fmt.Sprintf("package app\nfunc Caller%d(){ Alpha() }\n", i))
	}
	write(t, repo, "aaa.go", "package app\nfunc Broken( {")
	write(t, repo, "aab.ts", "import {value} from './value'; export function example(){return value}")
	write(t, repo, "aac.h", "namespace example { class Widget {}; }\n")
	ancestorTestCommit(t, repo, "resume fixture")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			dir, fresh := t.TempDir(), t.TempDir()
			var reused int
			opts := ProviderSnapshotOptions{Profile: profile, Workers: 1, IndexFilesReused: &reused}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			opts.Progress = func(e ProgressEvent) {
				if e.Phase == BuildPhaseParse && e.FilesDone >= 9 {
					cancel()
				}
			}
			if _, _, err := PreindexProviderSummary(ctx, repo, "test", opts, dir); !errors.Is(err, context.Canceled) {
				t.Fatalf("interruption: %v", err)
			}
			for _, files := range [][]string{nil, {"app.go"}} {
				_, _, err := loadOrBuildSearchGraphSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: profile, OnlyFiles: files}, dir, false)
				if err == nil || !strings.Contains(err.Error(), "partial index") {
					t.Fatalf("query should report partial index for %v, got %v", files, err)
				}
			}
			for _, worktree := range []bool{false, true} {
				_, err := SearchRepository(t.Context(), repo, "test", "Alpha", SearchOptions{Profile: profile, CacheDir: dir, Worktree: worktree, IndexAllFiles: true})
				if !errors.Is(err, errPartialIndex) {
					t.Fatalf("worktree=%v: expected partial index, got %v", worktree, err)
				}
			}
			journals, err := filepath.Glob(filepath.Join(dir, "search", "*", "*.partial"))
			if err != nil || len(journals) != 1 {
				t.Fatalf("journals=%v err=%v", journals, err)
			}
			// Simulate a release that changed C++ but not C. The routed
			// input key for a .h stays the same, so only the parsed
			// revision distinguishes the old pack from this journal.
			data, err := os.ReadFile(journals[0])
			if err != nil {
				t.Fatal(err)
			}
			header := readExtractionPack(bytes.TrimPrefix(data, []byte(partialMagic)))["aac.h"]
			if header.Language != "C++" || header.Revision != fileIdentityRevision("C++") {
				t.Fatalf("expected current C++ header in journal, got %q revision %q", header.Language, header.Revision)
			}
			header.Revision = "old"
			header.Digest = header.checksum(header.Input)
			policy, err := CaptureProviderCachePolicy(repo, opts)
			if err != nil {
				t.Fatal(err)
			}
			pack := newIndexExtraction(t.Context(), dir, repo, repoKey(t.Context(), repo), policy)
			if err := pack.writePack(map[string]declarationFrames{"aac.h": header}); err != nil {
				t.Fatal(err)
			}
			// A process can die partway through a length or a payload.
			f, err := os.OpenFile(journals[0], os.O_APPEND|os.O_WRONLY, 0)
			if err != nil {
				t.Fatal(err)
			}
			_, err = f.Write([]byte{0x81})
			if closeErr := f.Close(); err != nil || closeErr != nil {
				t.Fatalf("tear journal: %v %v", err, closeErr)
			}
			var resumedSymbols int
			opts.Progress = func(e ProgressEvent) {
				if e.Phase == BuildPhaseParse && e.FilesDone == 9 {
					resumedSymbols = e.Symbols
				}
			}
			if _, hit, err := PreindexProviderSummary(t.Context(), repo, "test", opts, dir); err != nil || hit || reused != 8 {
				t.Fatalf("resume: reused=%d hit=%v err=%v", reused, hit, err)
			}
			if resumedSymbols < 8 {
				t.Fatalf("missing reused symbols in checkpoint progress: %d", resumedSymbols)
			}
			opts.Progress = nil
			if _, err := os.Stat(journals[0]); !errors.Is(err, os.ErrNotExist) {
				t.Fatalf("journal left after publication: %v", err)
			}
			opts.ForceRebuild = true
			if _, hit, err := PreindexProviderSummary(t.Context(), repo, "test", opts, fresh); err != nil || hit || reused != 0 {
				t.Fatalf("force: reused=%d hit=%v err=%v", reused, hit, err)
			}
			compareIndexWithForce(t, dir, fresh)
			if profile != ProfileSyntaxOnly {
				facts := func(root string) []byte {
					packs, err := filepath.Glob(filepath.Join(root, "extraction", "*", "*.pack"))
					if err != nil || len(packs) != 1 {
						t.Fatalf("packs=%v err=%v", packs, err)
					}
					data, err := os.ReadFile(packs[0])
					if err != nil {
						t.Fatal(err)
					}
					return readExtractionPack(data)["aab.ts"].Facts
				}
				if got, want := facts(dir), facts(fresh); len(want) == 0 || !bytes.Equal(got, want) {
					t.Fatalf("resumed imports %s, fresh %s", got, want)
				}
			}
		})
	}
}

func TestIndexResumeKeepsCurrentPack(t *testing.T) {
	frame := declarationFrames{Input: "same", Language: "C++", Revision: fileIdentityRevision("C++")}
	c := indexExtraction{partial: &partialIndex{frames: map[string]declarationFrames{"a.h": frame}}}
	frame.Resolution = []byte("complete")
	c.previous = map[string]declarationFrames{"a.h": frame}
	c.resume()
	if !bytes.Equal(c.previous["a.h"].Resolution, frame.Resolution) {
		t.Fatal("journal displaced a current complete header")
	}
}

func TestPartialIndexIsolation(t *testing.T) {
	dir := t.TempDir()
	entry := cacheEntry{root: dir, relative: filepath.Join("search", "v1", strings.Repeat("a", 64)+".json.gz")}
	other := entry
	other.relative = strings.Replace(other.relative, strings.Repeat("a", 64), strings.Repeat("b", 64), 1)
	first := beginPartialIndex(entry, false)
	if first == nil {
		t.Fatal("no journal")
	}
	defer first.close()
	if !hasPartialIndex(entry) || hasPartialIndex(other) {
		t.Fatal("partial marker escaped complete cache key")
	}
	frame := declarationFrames{Input: strings.Repeat("1", 64), Language: "Go", Rows: []byte("data")}
	frame.Digest = frame.checksum(frame.Input)
	if err := writeExtractionFrame(first.file, "one.go", frame); err != nil {
		t.Fatal(err)
	}
	frame.Rows[0] ^= 1
	if err := writeExtractionFrame(first.file, "two.go", frame); err != nil {
		t.Fatal(err)
	}
	second := beginPartialIndex(entry, false)
	if second == nil {
		t.Fatal("no replacement journal")
	}
	defer second.close()
	first.remove()
	if !hasPartialIndex(entry) || len(second.frames) != 1 || string(second.frames["one.go"].Rows) != "data" {
		t.Fatal("corrupt frame reused or complete prefix lost")
	}
	forced := beginPartialIndex(entry, true)
	if forced == nil {
		t.Fatal("no forced journal")
	}
	defer forced.close()
	if len(forced.frames) != 0 || forced.size != 0 {
		t.Fatal("force reused interrupted work")
	}
	forced.remove()
	if hasPartialIndex(entry) {
		t.Fatal("published journal remains visible")
	}
}

func TestFailedIndexReleasesQueries(t *testing.T) {
	repo, dir := cacheTestRepo(t), t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFast}
	failure := errors.New("verification failed")
	var entry cacheEntry
	_, _, err := preindexProviderSnapshotWithPersistenceVerifier(t.Context(), repo, "test", opts, dir, func(e cacheEntry) (cacheDigest, error) {
		entry = e
		if !hasPartialIndex(e) {
			t.Fatal("missing journal during verification")
		}
		key := strings.TrimSuffix(filepath.Base(e.relative), ".json.gz")
		lock, err := openCompleteBuildLockFile(dir, "search", searchSnapshotCacheVersion(), key)
		if err != nil {
			t.Fatal(err)
		}
		defer lock.Close()
		if err := tryLockBuildLockFile(lock); !errors.Is(err, errBuildLockBusy) {
			t.Errorf("index did not hold the query lock during publication: %v", err)
		}
		if err := os.Remove(filepath.Join(e.root, e.relative)); err != nil {
			t.Fatal(err)
		}
		return cacheDigest{}, failure
	})
	if !errors.Is(err, failure) || hasPartialIndex(entry) {
		t.Fatalf("failed build left a blocking journal: %v", err)
	}
	if _, hit, err := loadOrBuildSearchGraphSnapshot(t.Context(), repo, "test", opts, dir, false); err != nil || hit {
		t.Fatalf("fresh query after error: hit=%v err=%v", hit, err)
	}
}

func TestPartialIndexAllowsBoundedSelection(t *testing.T) {
	repo, dir := cacheTestRepo(t), t.TempDir()
	write(t, repo, "other.go", "package app\nfunc Other() {}")
	ancestorTestCommit(t, repo, "bounded")
	opts := ProviderSnapshotOptions{Profile: ProfileFast}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	opts.Progress = func(e ProgressEvent) {
		if e.Phase == BuildPhaseParse {
			cancel()
		}
	}
	if _, _, err := PreindexProviderSummary(ctx, repo, "test", opts, dir); !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	opts.Progress = nil
	for _, tc := range []struct {
		path     string
		disabled bool
	}{{"app.go", true}, {"other.go", false}} {
		opts.OnlyFiles = []string{tc.path}
		opts.coldComplete = coldCompletePolicy{disabled: tc.disabled, sourceFiles: coldCompleteSnapshotMaxFiles + 1}
		if tc.disabled {
			opts.coldComplete.sourceFiles = 2
		}
		s, hit, err := loadOrBuildSearchGraphSnapshot(t.Context(), repo, "test", opts, dir, false)
		if err != nil || hit || len(s.Files) != 1 || s.Files[0].Path != tc.path {
			t.Fatalf("%s: hit=%v files=%v err=%v", tc.path, hit, s.Files, err)
		}
	}
}

// Implicit search and focused lookups share the explicit index for their route.
// The presence of another route's warm index must never count as a hit.
func TestRoutedLookupCacheIsolation(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	const version = "routed-lookup"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	for _, name := range []string{"BeforeEdit", "AfterEdit"} {
		write(t, repo, "lookup.go", "package app\nfunc "+name+"() {}\n")
		ancestorTestCommit(t, repo, name)
		for _, route := range []string{"off", "go,rust", "go", "all", "rust,go"} {
			t.Setenv(nextEnv, route)
			snap, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir)
			if err != nil || hit != (route == "rust,go") || !hasSymbolNamed(snap.Symbols, name) {
				t.Fatalf("index %s %q: hit=%v err=%v", route, name, hit, err)
			}
			got, err := SearchRepository(ctx, repo, version, name, SearchOptions{
				Profile: ProfileFull, TopK: 5, CacheDir: dir,
			})
			if err != nil || !got.Stats.IndexCacheHit || len(got.Results) == 0 || got.Results[0].SymbolName != name {
				t.Fatalf("warm search %s %q: hit=%v results=%v err=%v", route, name, got.Stats.IndexCacheHit, got.Results, err)
			}
			lookup, hit, err := LoadOrBuildProviderSnapshot(ctx, repo, version, opts, dir, false)
			if err != nil || !hit || !hasSymbolNamed(lookup.Symbols, name) {
				t.Fatalf("warm lookup %s %q: hit=%v err=%v", route, name, hit, err)
			}
		}
	}
}

func TestRoutedStoreDescriptorIsolation(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	ctx, repo := t.Context(), cacheTestRepo(t)
	const version = "routed-store"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	for _, routes := range [][]string{{"off", "go", "all"}, {"go", "all", "off"}} {
		dir := t.TempDir()
		var canonical SearchStoreDescriptor
		paths := make(map[string]string)
		for _, route := range routes {
			t.Setenv(nextEnv, route)
			if _, err := DescribeSearchStore(ctx, repo, version, dir, opts); !errors.Is(err, ErrSearchStoreMissing) {
				t.Fatalf("unbuilt store %s: %v", route, err)
			}
			if _, err := LoadSearchStoreContext(ctx, repo, version, dir, "store", opts, 3, 3, 3); !errors.Is(err, ErrSearchStoreMissing) {
				t.Fatalf("unbuilt context %s: %v", route, err)
			}
			if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || hit {
				t.Fatalf("cold index %s: hit=%v error=%v", route, hit, err)
			}
			got, err := DescribeSearchStore(ctx, repo, version, dir, opts)
			if err != nil {
				t.Fatalf("store %s: %v", route, err)
			}
			if _, err := LoadSearchStoreContext(ctx, repo, version, dir, "store", opts, 3, 3, 3); err != nil {
				t.Fatalf("context %s: %v", route, err)
			}
			if previous, ok := paths[got.Path]; ok || got.Path == "" {
				t.Fatalf("route %s shares path %q with %s", route, got.Path, previous)
			}
			paths[got.Path] = route
			entries, err := os.ReadDir(filepath.Dir(got.Path))
			if err != nil {
				t.Fatal(err)
			}
			for _, entry := range entries {
				if !searchStoreSidecarName(entry.Name()) {
					continue
				}
				if _, ok := paths[filepath.Join(filepath.Dir(got.Path), entry.Name())]; !ok {
					t.Fatalf("route %s published an extra descriptor: %s", route, entry.Name())
				}
			}
			// The physical store belongs to this route. Equal records must
			// still describe identical content to external consumers.
			got.Path = ""
			if len(paths) == 1 {
				canonical = got
			}
			a, _ := json.Marshal(canonical)
			b, _ := json.Marshal(got)
			if !bytes.Equal(a, b) {
				t.Fatalf("store %s: got %s want %s", route, b, a)
			}
		}
	}
}

func TestRoutedStoreProtectsExistingDescriptor(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	const version = "routed-store-preserve"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	t.Setenv(nextEnv, "off")
	if _, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil {
		t.Fatal(err)
	}
	ordinary, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil {
		t.Fatal(err)
	}
	// Simulate unrelated contents at the public path. A routed command
	// must neither replace the file nor hand out the unusable path.
	sentinel := []byte("invalid store")
	if err := os.WriteFile(ordinary.Path, sentinel, 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv(nextEnv, "all")
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || hit {
		t.Fatalf("routed hit=%v error=%v", hit, err)
	}
	got, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil || got.Path == ordinary.Path || got.EntryDigest != ordinary.EntryDigest {
		t.Fatalf("routed descriptor %+v error=%v", got, err)
	}
	if data, err := os.ReadFile(ordinary.Path); err != nil || !bytes.Equal(data, sentinel) {
		t.Fatalf("ordinary store changed: %v", err)
	}
}

func TestRoutedStoreDoesNotPublishOrdinaryIndex(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(nextEnv, "all")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	const version = "routed-store-disabled"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil {
		t.Fatal(err)
	}
	t.Setenv(nextEnv, "off")
	t.Setenv(searchStoreEnv, "0")
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || hit {
		t.Fatalf("ordinary index: hit=%v err=%v", hit, err)
	}
	for _, enabled := range []string{"0", "1"} {
		t.Setenv(searchStoreEnv, enabled)
		if _, err := DescribeSearchStore(ctx, repo, version, dir, opts); !errors.Is(err, ErrSearchStoreMissing) {
			t.Fatalf("ordinary store enabled=%s: %v", enabled, err)
		}
		if _, err := LoadSearchStoreContext(ctx, repo, version, dir, "store", opts, 3, 3, 3); !errors.Is(err, ErrSearchStoreMissing) {
			t.Fatalf("ordinary context enabled=%s: %v", enabled, err)
		}
	}
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || !hit {
		t.Fatalf("repair: hit=%v err=%v", hit, err)
	}
	if _, err := DescribeSearchStore(ctx, repo, version, dir, opts); err != nil {
		t.Fatal(err)
	}
}

// An ordinary gzip entry without a store must neither block a routed
// descriptor nor become readable through the routed store.
func TestRoutedStoreFollowsDisabledOrdinaryIndex(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	ctx, repo, dir := t.Context(), cacheTestRepo(t), t.TempDir()
	const version = "routed-store-disabled-first"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	t.Setenv(nextEnv, "off")
	t.Setenv(searchStoreEnv, "0")
	if _, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil {
		t.Fatal(err)
	}
	t.Setenv(searchStoreEnv, "1")
	t.Setenv(nextEnv, "go,python")
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || hit {
		t.Fatalf("routed hit=%v err=%v", hit, err)
	}
	got, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv(nextEnv, "off")
	if _, err := DescribeSearchStore(ctx, repo, version, dir, opts); !errors.Is(err, ErrSearchStoreMissing) {
		t.Fatalf("ordinary store used routed sidecar: %v", err)
	}
	if _, err := LoadSearchStoreContext(ctx, repo, version, dir, "store", opts, 3, 3, 3); !errors.Is(err, ErrSearchStoreMissing) {
		t.Fatalf("ordinary context used routed sidecar: %v", err)
	}
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil || !hit {
		t.Fatalf("repair hit=%v err=%v", hit, err)
	}
	want, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil || got.Path == want.Path || got.EntryDigest != want.EntryDigest {
		t.Fatalf("routed %q vs ordinary %q: %v", got.Path, want.Path, err)
	}
}

// Exercise the retention pass with two different trees and profiles.
// Each publication must occupy only one history slot.
func TestRoutedStoreKeepsAncestor(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "go,python")
	t.Setenv(searchStoreKeepEnv, "2")
	repo, dir := ancestorTestRepo(t), t.TempDir()
	ancestorTestBuildStore(t, repo, dir, ancestorTestVersion, ancestorTestOptions)
	first := ancestorTestRev(t, repo, "HEAD")
	ancestorTestRefactorCommit(t, repo)
	fast := ancestorTestOptions
	fast.Profile = ProfileFast
	ancestorTestBuildStore(t, repo, dir, ancestorTestVersion, fast)
	query := func() (SearchStoreContext, error) {
		return LoadSearchStoreContextAllowingAncestor(t.Context(), repo, ancestorTestVersion, dir, "render", ancestorTestOptions, 10, 10, 0, 1)
	}
	got, err := query()
	if err != nil || got.Stale == nil || got.Stale.AncestorCommit != first {
		t.Fatalf("stale=%+v err=%v", got.Stale, err)
	}
	for _, route := range []string{"off", "go", "all"} {
		t.Setenv(nextEnv, route)
		if _, err := query(); !errors.Is(err, ErrSearchStoreMissing) {
			t.Fatalf("cross-route ancestor %s: %v", route, err)
		}
	}
}

// The source count selects the genuine spool branch. A tiny ordinary index
// would miss the joint extraction, boundary lookup and publication path.
func TestRoutedSpoolResolution(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "all")
	t.Setenv(searchStoreEnv, "1")
	repo, dir := cacheTestRepo(t), t.TempDir()
	for n := 0; n < 175; n++ {
		write(t, repo, fmt.Sprintf("p%03d.go", n), fmt.Sprintf("package app\nfunc Stable%d() int { return 1 }\n", n))
	}
	ancestorTestCommit(t, repo, "spool")
	ctx := t.Context()
	spool := &indexSpool{ctx: ctx, growth: func() int64 { return 16 << 20 }}
	defer spool.close()
	var resolution IndexResolutionStats
	var reused int
	options := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused, IndexResolution: &resolution, indexSpool: spool}
	index := func() ProviderSnapshot {
		t.Helper()
		snap, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", options, dir)
		if err != nil || hit || !spool.active() {
			t.Fatalf("spool=%v hit=%v err=%v", spool.active(), hit, err)
		}
		return snap
	}
	index()
	write(t, repo, "p001.go", "package app\nfunc Stable1() int { return 2 }\n")
	ancestorTestCommit(t, repo, "edit")
	updated := index()
	if reused != 175 || resolution.ResolutionFallback || resolution.FilesResolved != 1 {
		t.Fatalf("reused=%d resolution=%+v", reused, resolution)
	}
	checkRoutedIndexReplay(t, repo, dir, "dev", updated.Header)
	for _, c := range []*indexExtraction{{}, {routedProfile: ProfileFull}} {
		if c.boundForSpool(175, 1) || c.boundForSpool(1<<20, 16<<20) {
			t.Fatal("retained an extraction pack without memory headroom")
		}
	}
}

func TestRoutedIndexRustStandaloneAliases(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(nextEnv, "rust")
	t.Setenv(searchStoreEnv, "1")
	repo, dir := cacheTestRepo(t), t.TempDir()
	git(t, repo, "rm", "app.go")
	write(t, repo, "east.rs", "pub fn rate() -> i32 { 1 }\n")
	write(t, repo, "west.rs", "pub fn rate() -> i32 { 2 }\n")
	write(t, repo, "unused.rs", "pub fn rate() -> i32 { 3 }\n")
	const version = "routed-rust-standalone"
	var reused int
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}
	for i, targets := range [][2]string{{"east", "west"}, {"west", "east"}} {
		write(t, repo, "lib.rs", "pub mod east;\npub mod west;\n"+
			"use "+targets[0]+"::rate as local_rate;\n"+
			"use "+targets[1]+"::rate as foreign_rate;\n"+
			"pub fn pickup() -> i32 { local_rate() }\n"+
			"pub fn deliver() -> i32 { foreign_rate() }\n")
		ancestorTestCommit(t, repo, targets[0])
		snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
		if err != nil || hit || (i > 0 && reused != 3) {
			t.Fatalf("step=%d hit=%v reused=%d err=%v", i, hit, reused, err)
		}
		want := map[string]string{"pickup": targets[0], "deliver": targets[1]}
		for _, edge := range snap.Relations {
			if edge.Type != "CALLS" || !strings.Contains(edge.FromID, ":lib.rs:") {
				continue
			}
			caller := edge.FromID[strings.LastIndexByte(edge.FromID, ':')+1:]
			target, ok := want[caller]
			if !ok || !strings.HasSuffix(edge.ToID, ":"+target+".rs:function:rate") {
				t.Fatalf("step=%d unexpected call %s -> %s", i, edge.FromID, edge.ToID)
			}
			delete(want, caller)
		}
		if len(want) > 0 {
			t.Fatalf("step=%d missing calls %v", i, want)
		}
		checkRoutedIndexReplay(t, repo, dir, version, snap.Header)
	}
}

// The same pack may contain a reused resolution, a replacement and a revoked
// fragment. Neither map may pin the payloads, including an oversized outlier.
func TestRoutedResolutionSpoolRoundTrip(t *testing.T) {
	dir := t.TempDir()
	entry := cacheEntry{root: dir, relative: filepath.Join("extraction", extractionVersion(), "test.pack")}
	newIndex := func() *indexExtraction {
		c := &indexExtraction{entry: entry, routedProfile: ProfileFull}
		t.Cleanup(c.fragments.close)
		c.start()
		return c
	}
	files := []providerFileResult{}
	first := newIndex()
	initial := []string{`{"old":1}`, `{"old":2}`, `{"old":3}`, `{"old":4}`}
	for i, raw := range initial {
		path := fmt.Sprintf("f%d.ts", i)
		r := providerFileResult{path: path, parsed: true, file: &FileRecord{ID: path}, source: "export const x = 1;", language: "TypeScript"}
		files = append(files, r)
		first.lookup(r)
		first.capture(r, bytes.NewBufferString("{}\n"))
		first.addFacts(path, []byte("{}"))
		first.addResolution(path, []byte(raw))
		if d := first.next[path]; d.Resolution != nil || d.span == nil {
			t.Fatalf("resolution kept in memory for %q", path)
		}
	}
	if err := first.writePack(first.next); err != nil {
		t.Fatal(err)
	}
	edit := newIndex()
	for i, r := range files {
		if d := edit.previous[r.path]; d.span == nil || d.Resolution != nil {
			t.Fatalf("old resolution not on disk for %q", r.path)
		}
		got, ok := edit.lookup(r)
		if !ok || string(got.Resolution) != initial[i] || edit.next[r.path].Resolution != nil {
			t.Fatalf("lookup %s: ok=%v, data=%s", r.path, ok, got.Resolution)
		}
	}
	replacement := `{"large":"` + strings.Repeat("x", 300<<10) + `"}`
	edit.addResolution(files[1].path, []byte(replacement))
	edit.addResolution(files[2].path, []byte("null"))
	edit.addResolution(files[3].path, []byte(`{"new":4}`))
	edit.addFacts(files[3].path, []byte(`{"late":true}`))
	if err := edit.writePack(edit.next); err != nil {
		t.Fatal(err)
	}
	if edit.fragments.file != nil || edit.fragments.previous != nil {
		t.Fatal("held files across rename")
	}
	blob, err := os.ReadFile(filepath.Join(dir, entry.relative))
	if err != nil {
		t.Fatal(err)
	}
	persisted := readExtractionPack(blob)
	wants := []string{initial[0], replacement, "", `{"new":4}`}
	warm := newIndex()
	for i, r := range files {
		if d := persisted[r.path]; string(d.Resolution) != wants[i] || string(d.Rows) != "{}\n" || len(d.Facts) == 0 {
			t.Fatalf("bad wire frame for %s", r.path)
		}
		d, ok := warm.lookup(r)
		if !ok || string(d.Resolution) != wants[i] {
			t.Fatalf("bad reuse for %s", r.path)
		}
	}
	if cap(warm.fragments.scratch) > 256<<10 {
		t.Fatalf("retained oversized buffer %d", cap(warm.fragments.scratch))
	}
}

func TestRoutedResolutionSpoolDamage(t *testing.T) {
	dir := t.TempDir()
	entry := cacheEntry{root: dir, relative: filepath.Join("extraction", extractionVersion(), "test.pack")}
	path := filepath.Join(dir, entry.relative)
	r := providerFileResult{path: "f.ts", parsed: true, file: &FileRecord{ID: "id"}, language: "TypeScript"}
	makeIndex := func() *indexExtraction {
		c := &indexExtraction{entry: entry, routedProfile: ProfileFull}
		t.Cleanup(c.fragments.close)
		c.start()
		return c
	}
	first := makeIndex()
	first.lookup(r)
	first.capture(r, bytes.NewBufferString("{}\n"))
	first.addFacts(r.path, []byte("{}"))
	first.addResolution(r.path, []byte(`{"n":1}`))
	if err := first.writePack(first.next); err != nil {
		t.Fatal(err)
	}
	base, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	// A changed file behind a held descriptor must not supply a forged
	// resolution, even if the replacement is also valid JSON.
	changed := makeIndex()
	span := changed.previous[r.path].span
	if span == nil {
		t.Fatal("missing previous resolution")
	}
	f, err := os.OpenFile(path, os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	_, err = f.WriteAt([]byte(`{"n":2}`), span.offset)
	if closeErr := f.Close(); err != nil || closeErr != nil {
		t.Fatalf("edit: %v close: %v", err, closeErr)
	}
	d, ok := changed.lookup(r)
	if !ok || len(d.Resolution) != 0 || d.span != nil || string(d.Facts) != "{}" || d.checksum(d.Input) != d.Digest {
		t.Fatal("failed to isolate late damage")
	}
	changed.fragments.close()
	if bad := makeIndex(); bad.previous != nil || bad.fragments.previous != nil {
		t.Fatal("corrupt pack accepted")
	}
	if err := os.WriteFile(path, base, 0600); err != nil {
		t.Fatal(err)
	}
	staged := makeIndex()
	if _, hit := staged.lookup(r); !hit {
		t.Fatal("no hit")
	}
	staged.addResolution(r.path, []byte(`{"n":3}`))
	if err := staged.fragments.writer.Flush(); err != nil {
		t.Fatal(err)
	}
	if err := staged.fragments.file.Truncate(1); err != nil {
		t.Fatal(err)
	}
	if err := staged.writePack(staged.next); err == nil {
		t.Fatal("published torn replacement")
	}
	got, err := os.ReadFile(path)
	if err != nil || !bytes.Equal(got, base) {
		t.Fatalf("lost previous pack: %v", err)
	}
	// Failure to open optional scratch storage only drops the new fragment.
	noScratch := makeIndex()
	noScratch.lookup(r)
	noScratch.entry.root = path
	noScratch.addResolution(r.path, []byte(`{"n":4}`))
	kept := noScratch.next[r.path]
	if err := noScratch.fragments.load(&kept); err != nil {
		t.Fatal(err)
	}
	if kept.resolutionSize() != 0 || string(kept.Facts) != "{}" || kept.Rows == nil || kept.Digest != kept.checksum(kept.Input) {
		t.Fatal("missing scratch storage lost declarations or retained stale resolution")
	}
}

func TestRoutedResolutionSpoolBudget(t *testing.T) {
	entry := cacheEntry{root: t.TempDir(), relative: filepath.Join("extraction", extractionVersion(), "test.pack")}
	frame := declarationFrames{Rows: []byte("{}\n"), Facts: []byte("{}")}
	const data = `{"ok":true}`
	localSize := len(frame.Rows) + len(frame.Facts)
	c := indexExtraction{entry: entry, routedProfile: ProfileFull, spoolLimit: localSize + len(data), size: localSize, next: map[string]declarationFrames{"f": frame}}
	defer c.fragments.close()
	c.addResolution("f", []byte(data))
	if c.size != c.limit() || c.fragments.size != len(data) {
		t.Fatal("did not accept exact limit")
	}
	// Even repeated updates to the same path cannot grow the append-only
	// scratch file past the separate disk budget. Simulate a nearly full file.
	c.fragments.size = c.packLimit() - 1
	c.addResolution("f", []byte(data))
	if c.size != localSize || c.fragments.size != c.packLimit()-1 || c.next["f"].resolutionSize() != 0 {
		t.Fatal("spool exceeded limit or kept stale resolution")
	}
}

// Exercise a real v3 pack larger than twice the live budget. A resident
// previous generation or a cumulative live-size check would lose these hits.
func TestRoutedPressureKeepsDiskGenerations(t *testing.T) {
	entry := cacheEntry{root: t.TempDir(), relative: filepath.Join("extraction", extractionVersion(), "spans.pack")}
	path := filepath.Join(entry.root, entry.relative)
	open := func() *indexExtraction {
		t.Helper()
		c := &indexExtraction{entry: entry, routedProfile: ProfileFull}
		if !c.boundForSpool(24, 16<<20) {
			t.Fatal("insufficient metadata allowance")
		}
		c.start()
		t.Cleanup(c.fragments.close)
		return c
	}
	assertSpans := func(d declarationFrames) {
		t.Helper()
		if d.rows == nil || d.facts == nil || d.span == nil || d.Rows != nil || d.Facts != nil || d.Resolution != nil {
			t.Fatal("expected three disk spans and no resident payloads")
		}
	}
	languages := []string{"TypeScript", "Go", "Python", "C++", "Rust", "Lua"}
	rows := "{\"name\":\"" + strings.Repeat("x", 64<<10) + "\"}\n"
	facts := `{"files":"` + strings.Repeat("f", 48<<10) + `"}`
	res := `{"calls":"` + strings.Repeat("r", 16<<10) + `"}`
	var files []providerFileResult
	base := open()
	for i := 0; i < 24; i++ {
		name := fmt.Sprintf("entry-%02d", i)
		file := providerFileResult{path: name, parsed: true, source: "body", language: languages[i%len(languages)], file: &FileRecord{ID: name}}
		files = append(files, file)
		base.lookup(file)
		base.capture(file, bytes.NewBufferString(rows))
		base.addFacts(name, []byte(facts))
		base.addResolution(name, []byte(res))
		assertSpans(base.next[name])
	}
	if base.size <= 2*base.limit() {
		t.Fatal("test did not cross old pack limit")
	}
	base.publish(SnapshotHeader{})
	original, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	// Hold two independent readers. Neither may re-open spans by name.
	weak, missing, update := open(), open(), open()
	for _, idx := range []*indexExtraction{weak, update} {
		for _, file := range files {
			assertSpans(idx.previous[file.path])
			d, ok := idx.lookup(file)
			if !ok || string(d.Rows) != rows || string(d.Facts) != facts || string(d.Resolution) != res {
				t.Fatalf("failed to read %s under pressure", file.path)
			}
			assertSpans(idx.next[file.path])
		}
	}
	target := files[0].path
	weak.addResolution(target, []byte("null"))
	if weak.next[target].resolutionSize() > 0 {
		t.Fatal("explicit null failed to revoke stale result")
	}
	weak.publish(SnapshotHeader{})
	if got, err := os.ReadFile(path); err != nil || !bytes.Equal(got, original) {
		t.Fatalf("incomplete replacement evicted complete pack: %v", err)
	}
	weak.fragments.close()
	// Even if a resolution arrived, a newly parsed file without facts
	// cannot take the place of a reusable local extraction.
	changed := files[0]
	changed.source = "new"
	missing.lookup(changed)
	missing.capture(changed, bytes.NewBufferString(rows))
	missing.addResolution(target, []byte(res))
	missing.publish(SnapshotHeader{})
	if got, err := os.ReadFile(path); err != nil || !bytes.Equal(got, original) {
		t.Fatalf("missing facts evicted complete pack: %v", err)
	}
	missing.fragments.close()
	update.addFacts(target, []byte(`{"new":"facts"}`))
	update.addResolution(target, []byte(`{"new":"resolution"}`))
	update.publish(SnapshotHeader{})
	after := open()
	d, ok := after.lookup(files[0])
	if !ok || string(d.Rows) != rows || string(d.Facts) != `{"new":"facts"}` || string(d.Resolution) != `{"new":"resolution"}` {
		t.Fatal("late replacements or old declarations lost")
	}
}

func TestRoutedPressureOutliers(t *testing.T) {
	entry := cacheEntry{root: t.TempDir(), relative: filepath.Join("extraction", extractionVersion(), "outliers.pack")}
	name := filepath.Join(entry.root, entry.relative)
	base := &indexExtraction{entry: entry, routedProfile: ProfileFull}
	base.start()
	t.Cleanup(base.fragments.close)
	small := providerFileResult{path: "small.py", language: "Python", parsed: true, file: &FileRecord{ID: "small"}}
	big := providerFileResult{path: "big.rs", language: "Rust", parsed: true, file: &FileRecord{ID: "big"}}
	largeAnswer := providerFileResult{path: "service.ts", language: "TypeScript", parsed: true, file: &FileRecord{ID: "service"}}
	for _, r := range []providerFileResult{big, small, largeAnswer} {
		base.lookup(r)
		data := "{}\n"
		if r.path == big.path {
			data = strings.Repeat(data, 400000)
		}
		base.capture(r, bytes.NewBufferString(data))
		base.addFacts(r.path, []byte("{}"))
		answer := "{}"
		if r.path == largeAnswer.path {
			answer = `{"result":"` + strings.Repeat("x", 1<<20) + `"}`
		}
		base.addResolution(r.path, []byte(answer))
	}
	base.publish(SnapshotHeader{})
	old, err := os.ReadFile(name)
	if err != nil {
		t.Fatal(err)
	}
	c := &indexExtraction{entry: entry, routedProfile: ProfileFull, spoolLimit: 1 << 20}
	c.start()
	defer c.fragments.close()
	if !c.fragments.limited {
		t.Fatal("expected oversized frame rejection")
	}
	if _, hit := c.lookup(big); hit {
		t.Fatal("over-budget declaration accepted")
	}
	if d, hit := c.lookup(largeAnswer); !hit || len(d.Resolution) != 0 || string(d.Facts) != "{}" {
		t.Fatal("oversized resolution displaced valid declarations")
	}
	if _, hit := c.lookup(small); !hit {
		t.Fatal("oversized declaration disabled unrelated hit")
	}
	c.publish(SnapshotHeader{})
	if got, err := os.ReadFile(name); err != nil || !bytes.Equal(got, old) {
		t.Fatalf("outlier lost full pack: %v", err)
	}
}

func TestRoutedPressureLatePayloadDamage(t *testing.T) {
	for _, field := range []string{"rows", "facts"} {
		t.Run(field, func(t *testing.T) {
			entry := cacheEntry{root: t.TempDir(), relative: filepath.Join("extraction", extractionVersion(), "damage.pack")}
			c := &indexExtraction{entry: entry, routedProfile: ProfileFull}
			c.start()
			defer c.fragments.close()
			r := providerFileResult{path: "app.go", language: "Go", parsed: true, file: &FileRecord{ID: "app"}}
			c.lookup(r)
			c.capture(r, bytes.NewBufferString("{}\n"))
			c.addFacts(r.path, []byte("{}"))
			c.addResolution(r.path, []byte("{}"))
			c.publish(SnapshotHeader{})
			read := &indexExtraction{entry: entry, routedProfile: ProfileFull}
			read.start()
			defer read.fragments.close()
			d := read.previous[r.path]
			p := d.rows
			if field == "facts" {
				p = d.facts
			}
			if p == nil {
				t.Fatal("no span")
			}
			f, err := os.OpenFile(filepath.Join(entry.root, entry.relative), os.O_WRONLY, 0)
			if err != nil {
				t.Fatal(err)
			}
			_, err = f.WriteAt([]byte{'x'}, p.offset+1)
			if closeErr := f.Close(); err != nil || closeErr != nil {
				t.Fatalf("%v / %v", err, closeErr)
			}
			if _, ok := read.lookup(r); ok {
				t.Fatal("supplied corrupt cached local data")
			}
		})
	}
}

func TestRoutedPressurePartialPublisher(t *testing.T) {
	for _, publishedFirst := range []bool{false, true} {
		entry := cacheEntry{root: t.TempDir(), relative: filepath.Join("extraction", extractionVersion(), "start.pack")}
		r := providerFileResult{path: "a.rs", language: "Rust", parsed: true, file: &FileRecord{ID: "one"}}
		// Both publishers observe a cold cache before either has finished.
		start := func(answer string) *indexExtraction {
			c := &indexExtraction{entry: entry, routedProfile: ProfileFull, spoolLimit: 1 << 20}
			t.Cleanup(c.fragments.close)
			c.start()
			c.lookup(r)
			c.capture(r, bytes.NewBufferString("{}\n"))
			c.addFacts(r.path, []byte("{}"))
			c.addResolution(r.path, []byte(answer))
			return c
		}
		partial, complete := start("null"), start(`{"answer":1}`)
		if publishedFirst {
			complete.publish(SnapshotHeader{})
		}
		partial.publish(SnapshotHeader{})
		f, err := os.ReadFile(filepath.Join(entry.root, entry.relative))
		if err != nil {
			t.Fatal(err)
		}
		frame := readExtractionPack(f)[r.path]
		if string(frame.Facts) != "{}" || publishedFirst != (len(frame.Resolution) != 0) {
			t.Fatalf("partial writer replaced existing pack or lost first publication, previous=%v", publishedFirst)
		}
	}
}
