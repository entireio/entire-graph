package sem

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func overlayCompare(t *testing.T, repo, cache string, opts ProviderSnapshotOptions, changed int) (ProviderSnapshot, []byte) {
	t.Helper()
	opts.Worktree = true
	got, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
	if err != nil || hit || (got.Overlay != nil) != (changed > 0) {
		t.Fatalf("changed=%d hit=%t overlay=%+v err=%v", changed, hit, got.Overlay, err)
	}
	if changed > 0 {
		if got.Overlay.FilesReparsed != changed || got.Overlay.FilesReused+changed != got.Header.Stats.ParsedFiles || got.Overlay.ResolutionFiles != len(got.Files) {
			t.Fatalf("unexpected work: %+v vs %+v", got.Overlay, got.Header.Stats)
		}
		t.Logf("body overlay: %+v", got.Overlay)
	}
	fresh, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	left, err := json.Marshal(got)
	if err != nil {
		t.Fatal(err)
	}
	right, err := json.Marshal(fresh)
	if err != nil {
		t.Fatal(err)
	}
	overlayEqual(t, left, right)
	return got, left
}

func overlayEqual(t *testing.T, got, want []byte) {
	t.Helper()
	if !bytes.Equal(got, want) {
		i := 0
		for i < min(len(got), len(want)) && got[i] == want[i] {
			i++
		}
		t.Fatalf("mismatch at %d: got %s, want %s", i, got[max(0, i-50):min(len(got), i+180)], want[max(0, i-50):min(len(want), i+180)])
	}
}

func TestBodyOverlayParity(t *testing.T) {
	repo := cacheTestRepo(t)
	const withCall = "package app\nfunc Consumer(n int) int { return Producer(n) }\nfunc Later() int { return Consumer(0) }\n"
	const withoutCall = "package app\nfunc Consumer(n int) int {\n return n + 1\n}\nfunc Later() int { return Consumer(0) }\n"
	write(t, repo, "producer.go", "package app\nfunc Producer(n int) int { return n }\n")
	write(t, repo, "consumer.go", withCall)
	// Include unchanged dependencies, ownership, registration and diagnostics.
	write(t, repo, "broken.go", "package app\nfunc Broken( {\n")
	write(t, repo, "commands/consume.json", `{"function":"Consumer"}`)
	write(t, repo, "service.go", "package app\nimport \"net/http\"\nfunc Mux() { http.HandleFunc(\"/v1\", Serve) }\nfunc Serve(w http.ResponseWriter, r *http.Request) {}\n")
	write(t, repo, "model.hpp", "struct Model { int field; int get(); };\n")
	write(t, repo, "model.cpp", "#include \"model.hpp\"\nint Model::get() { return field; }\n")
	write(t, repo, "left.ts", "export function left(n: number) { return n + 1 }\n")
	write(t, repo, "right.ts", "import { left } from './left'\nexport function right(n: number) { return left(n) }\n")
	ancestorTestCommit(t, repo, "call")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			cache := t.TempDir()
			opts := ProviderSnapshotOptions{Profile: profile}
			original, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache)
			if err != nil {
				t.Fatal(err)
			}
			write(t, repo, "consumer.go", withoutCall)
			// Only syntax-only can replay the public declarations of broken.go.
			// The relation profiles must also reconstruct its omitted facts.
			reads := 1
			if profile != ProfileSyntaxOnly {
				reads++
			}
			updated, _ := overlayCompare(t, repo, cache, opts, reads)
			if !reflect.DeepEqual(updated.Header.PartialFailures, original.Header.PartialFailures) || len(updated.Header.PartialFailures) == 0 {
				t.Fatal("unchanged parse diagnostic lost or duplicated")
			}
			count := func(s ProviderSnapshot) int {
				n := 0
				for _, r := range s.Relations {
					if (r.Type == "CALLS" || r.Type == "DATA_FLOWS") && strings.Contains(r.FromID+r.ToID, "Producer") && strings.Contains(r.FromID+r.ToID, "Consumer") {
						n++
					}
				}
				return n
			}
			if profile == ProfileFull && (count(original) != 3 || count(updated) != 0) {
				t.Fatalf("call and two flows: %d -> %d", count(original), count(updated))
			}
			query := SearchOptions{Worktree: true, Profile: profile, CacheDir: cache, IndexAllFiles: true}
			result, err := SearchRepository(t.Context(), repo, "test", "Consumer", query)
			if err != nil || result.Stats.Overlay == nil || result.Stats.Overlay.FilesReparsed != reads {
				t.Fatalf("query overlay=%+v err=%v", result.Stats.Overlay, err)
			}
			if len(result.Results) == 0 {
				t.Fatal("expected a ranked Consumer result")
			}
			query.DisableCache = true
			fresh, err := SearchRepository(t.Context(), repo, "test", "Consumer", query)
			if err != nil || !reflect.DeepEqual(result.Results, fresh.Results) || !reflect.DeepEqual(result.Warnings, fresh.Warnings) || !reflect.DeepEqual(result.PartialFailures, fresh.PartialFailures) {
				t.Fatalf("ranking or diagnostics differ: %v", err)
			}
			write(t, repo, "consumer.go", withCall)
			clean, hit, err := LoadOrBuildProviderSnapshot(t.Context(), repo, "test", opts, cache, false)
			if err != nil || !hit || !reflect.DeepEqual(clean.Relations, original.Relations) {
				t.Fatalf("committed graph changed: hit=%v err=%v", hit, err)
			}
		})
	}
	write(t, repo, "consumer.go", withoutCall)
	ancestorTestCommit(t, repo, "remove")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	cache := t.TempDir()
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "consumer.go", withCall)
	overlayCompare(t, repo, cache, opts, 2)
}

func TestBodyOverlayEvidenceAcrossProducers(t *testing.T) {
	// Run both reducers against the disk-backed buffer, including spills
	// before the first evidence record. Other tests exercise the default.
	spillImmediately := 0
	repo := cacheTestRepo(t)
	const arg = "a int, b int, c int, d int, e int, f int, g int, h int"
	const call = "(a,b,c,d,e,f,g,h)"
	const one = "package app\nfunc One(" + arg + ") int { return Two" + call + " }\n"
	const simple = "package app\nfunc One(" + arg + ") int { return a }\n"
	write(t, repo, "two.go", "package app\nfunc Two("+arg+") int { return One"+call+" }\n")
	for _, base := range []string{one, simple} {
		write(t, repo, "one.go", base)
		ancestorTestCommit(t, repo, "mutual")
		cache := t.TempDir()
		opts := ProviderSnapshotOptions{Profile: ProfileFull, flowBufferBudget: &spillImmediately}
		if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
			t.Fatal(err)
		}
		update := simple
		if base == simple {
			update = one
		}
		write(t, repo, "one.go", update)
		got, _ := overlayCompare(t, repo, cache, opts, 1)
		flows, dropped, evidence := 0, 0, 0
		for _, r := range got.Relations {
			if r.Type == "DATA_FLOWS" {
				flows++
				dropped += r.EvidenceDropped
				evidence += len(r.Evidence)
			}
		}
		if flows != 2 || update == one && (dropped != 2 || evidence != 16) || update == simple && (dropped != 0 || evidence != 9) {
			t.Fatalf("flows=%d evidence=%d dropped=%d", flows, evidence, dropped)
		}
	}
}

func TestBodyOverlayGeneratedEdits(t *testing.T) {
	repo := cacheTestRepo(t)
	templates := map[string]string{
		"one.go":   "package app\nfunc AddOne(v int) int { return v + N }\n",
		"two.py":   "def add_two(v):\n    return v + N\n",
		"three.rs": "pub fn add_three(v: i32) -> i32 { v + N }\n",
		"four.ts":  "export function addFour(v: number) { return v + N }\n",
		"five.js":  "export function addFive(v) { return v + N }\n",
	}
	apply := func(n string) {
		for path, src := range templates {
			write(t, repo, path, strings.Replace(src, "N", n, 1))
		}
	}
	apply("1")
	ancestorTestCommit(t, repo, "generated")
	apply("123")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		cache := t.TempDir()
		opts := ProviderSnapshotOptions{Profile: profile}
		if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
			t.Fatal(err)
		}
		overlayCompare(t, repo, cache, opts, len(templates))
	}
}

func TestBodyOverlayFallbacks(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	const base = "package app\nfunc Consumer(n int) int { return n }\n"
	const edit = "package app\nfunc Consumer(n int) int { return n + 2 }\n"
	write(t, repo, "consumer.go", base)
	write(t, repo, "go.mod", "module example.org/app\n")
	write(t, repo, "lib.ts", "export function calc(v: number) { return v + 1 }\n")
	ancestorTestCommit(t, repo, "edit baseline")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	for name, source := range map[string]string{
		"signature": strings.Replace(base, "n int", "n uint", 1),
		"name":      strings.Replace(base, "Consumer", "Replacement", 1),
		"addition":  base + "func Another() {}\n",
		"import":    strings.Replace(base, "package app", "package app\nimport \"fmt\"", 1),
		"module":    strings.Replace(base, "package app", "package lib", 1),
	} {
		t.Run(name, func(t *testing.T) {
			write(t, repo, "consumer.go", source)
			overlayCompare(t, repo, cache, opts, 0)
		})
	}
	write(t, repo, "consumer.go", edit)
	write(t, repo, "lib.ts", "function calc(v: number) { return v + 1 }\n")
	overlayCompare(t, repo, cache, opts, 0)
	write(t, repo, "lib.ts", "export function calc(v: number) { return v + 1 }\n")
	write(t, repo, "go.mod", "module example.org/other\n")
	overlayCompare(t, repo, cache, opts, 0)
	write(t, repo, "go.mod", "module example.org/app\n")
	move := func(a, b string) {
		if err := os.Rename(filepath.Join(repo, a), filepath.Join(repo, b)); err != nil {
			t.Fatal(err)
		}
	}
	move("lib.ts", "renamed.ts")
	overlayCompare(t, repo, cache, opts, 0)
	move("renamed.ts", "lib.ts")
	overlayCompare(t, repo, cache, ProviderSnapshotOptions{Profile: ProfileFast}, 0)
	overlayCompare(t, repo, cache, ProviderSnapshotOptions{Profile: ProfileFull, MaxParseBytes: 199}, 0)
	overlayCompare(t, repo, t.TempDir(), opts, 0)
	policy := t.TempDir()
	write(t, policy, "ignore", "not-selected.go\n")
	overlayCompare(t, repo, cache, ProviderSnapshotOptions{Profile: ProfileFull, IgnoreFiles: []string{filepath.Join(policy, "ignore")}}, 0)
	// Identical file inventory, no concurrent edit and a matching variant.
	overlayCompare(t, repo, cache, opts, 1)
	selected := opts
	selected.OnlyFiles = []string{"consumer.go", "app.go"}
	overlayCompare(t, repo, cache, selected, 1)
	selected.OnlyFiles = []string{"app.go"}
	overlayCompare(t, repo, cache, selected, 0)
	rewriteCachedJSON(t, soleCacheArtifact(t, cache), func(obj map[string]any) { delete(obj, "parse_metadata") })
	overlayCompare(t, repo, cache, opts, 0)
}

func TestBodyOverlayBudgetAndInconsistentRead(t *testing.T) {
	repo := cacheTestRepo(t)
	writeAll := func(n int) {
		for i := 0; i <= maxOverlayEdits; i++ {
			write(t, repo, fmt.Sprintf("item%d.go", i), fmt.Sprintf("package app\nfunc Item%d() int { return %d }\n", i, n))
		}
	}
	writeAll(1)
	ancestorTestCommit(t, repo, "budget")
	opts := ProviderSnapshotOptions{Worktree: true}
	opts.afterWorktreeHash = func() { write(t, repo, "item0.go", "package app\nfunc Item0() int { return 12345 }\n") }
	if compareWorktree(t.Context(), repo, opts) != nil {
		t.Fatal("accepted a concurrent edit")
	}
	writeAll(2)
	opts.afterWorktreeHash = nil
	if compareWorktree(t.Context(), repo, opts) != nil {
		t.Fatal("accepted too many edits")
	}
}

func TestBodyOverlayChangedDiagnostics(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "app.go", "package app\n\nfunc Alpha() { Beta( }\nfunc Beta() {}\n")
	got, _ := overlayCompare(t, repo, cache, opts, 1)
	if len(got.Header.PartialFailures) == 0 {
		t.Fatal("edited file did not produce a diagnostic")
	}
}

// A terminal impact lookup supplies a progress callback. Preserve the
// overlay and its phase events even with warnings from both producers.
func TestBodyOverlayProgressAndWarningOrder(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "a.go", goGrammarGapSource)
	write(t, repo, "z.go", goGrammarGapSource)
	ancestorTestCommit(t, repo, "two grammar warnings")
	write(t, repo, "a.go", strings.Replace(goGrammarGapSource, "new(0)", "new(1)", 1))
	cache := t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	opts.Worktree = true
	opts.historyCochanges = &capturedFileCochanges{unavailable: true}
	var phases []BuildPhase
	opts.Progress = func(ev ProgressEvent) {
		if len(phases) == 0 || phases[len(phases)-1] != ev.Phase {
			phases = append(phases, ev.Phase)
		}
	}
	got, focused, hit, err := LoadFocusedProviderSnapshot(t.Context(), repo, "test", opts, cache, false, SnapshotFocus{Names: []string{"control"}})
	if err != nil || focused || hit || got.Overlay == nil || got.Overlay.FilesReparsed != 2 || got.Overlay.FilesReused != 1 {
		t.Fatalf("focused=%v hit=%v overlay=%+v err=%v", focused, hit, got.Overlay, err)
	}
	if !reflect.DeepEqual(phases, []BuildPhase{BuildPhaseInventory, BuildPhaseParse, BuildPhaseRelations, BuildPhaseFinalize}) {
		t.Fatalf("progress phases %v", phases)
	}
	opts.Progress = nil
	fresh, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	warnings := got.Header.Warnings
	if !reflect.DeepEqual(warnings, fresh.Header.Warnings) || len(warnings) != 4 ||
		warnings[1].Code != GoGrammarGapCode || warnings[1].FilePath != "a.go" ||
		warnings[2].Code != GoGrammarGapCode || warnings[2].FilePath != "z.go" ||
		warnings[3].Code != CochangeHistoryUnavailableCode {
		t.Fatalf("warnings: overlay=%+v fresh=%+v", warnings, fresh.Header.Warnings)
	}
}

func TestBodyOverlayCPPMetadataRoundTrip(t *testing.T) {
	want := ProviderSnapshot{Symbols: []SymbolRecord{
		{ID: "c-api", cLinkage: true},
		{ID: "declaration", bodyless: true, cPlusPlusOwners: []string{"Demo"}},
		{ID: "definition", cPlusPlusDefinitionName: "Demo::get"},
	}}
	cache := newCachedSearchSnapshot("test", "commit", "tree", ProviderSnapshotOptions{}, want, t.Context())
	entry, err := newCacheEntry(t.TempDir(), "search", "test-v1", validTestCacheKey(t))
	if err != nil {
		t.Fatal(err)
	}
	if err := writeSearchSnapshot(entry, cache); err != nil {
		t.Fatal(err)
	}
	got, err := readSearchSnapshot(entry)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(got.Snapshot.Symbols, want.Symbols) {
		t.Fatalf("restored symbols = %+v, want %+v", got.Snapshot.Symbols, want.Symbols)
	}
}

func TestBodyOverlayPrivateVueFacts(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "actions.ts", "export function save() {return 1}\n")
	write(t, repo, "Editor.vue", "<script setup lang=\"ts\">\nimport {save} from './actions'\n</script>\n<template><button @click=\"save\">Save</button></template>\n")
	ancestorTestCommit(t, repo, "component")
	cache := t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "actions.ts", "export function save() {return 2}\n")
	overlayCompare(t, repo, cache, opts, 0)
}

func TestBodyOverlayImportedObjectMethod(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "1")
	repo := cacheTestRepo(t)
	write(t, repo, "menu.js", "export const Menu = { Item() { return null } }\n")
	const app = "import { Menu } from './menu'\nexport function App() { return "
	write(t, repo, "App.tsx", app+"null }\n")
	ancestorTestCommit(t, repo, "menu")
	cache := t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "App.tsx", app+"<Menu.Item/> }\n")
	_, data := overlayCompare(t, repo, cache, opts, 1)
	if !bytes.Contains(data, []byte(`"detail":"Menu.Item"`)) {
		t.Fatal("missing render of the unchanged object method")
	}
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "0")
	overlayCompare(t, repo, cache, opts, 1)
	rewriteCachedJSON(t, soleCacheArtifact(t, cache), func(obj map[string]any) { delete(obj, "symbol_js_object_owners") })
	overlayCompare(t, repo, cache, opts, 0)
}

func TestBodyOverlayPrivateJSBlock(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "actions.ts", "export function save() {return 1}\n")
	write(t, repo, "scoped.js", "import {save} from './actions'\nexport function useLoader(ready) {\n if (ready) { function save() {} }\n function run() { return save() }\n return run\n}\n")
	ancestorTestCommit(t, repo, "block")
	cache := t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "actions.ts", "export function save() {return 2}\n")
	overlayCompare(t, repo, cache, opts, 1)
}

func TestBodyOverlayLegacyProjection(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	ctx, repo, cache := t.Context(), cacheTestRepo(t), t.TempDir()
	write(t, repo, "model.hpp", "struct Model { int get(); };\n")
	write(t, repo, "model.cpp", "#include \"model.hpp\"\nint Model::get() { return 1; }\n")
	write(t, repo, "consumer.go", "package app\nfunc Consumer() int { return 1 }\n")
	ancestorTestCommit(t, repo, "legacy")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, "test", opts, cache); err != nil || hit {
		t.Fatalf("source index: hit=%v err=%v", hit, err)
	}
	// Simulate an older entry without the private C++ definition metadata.
	rewriteCachedJSON(t, soleCacheArtifact(t, cache), func(obj map[string]any) {
		delete(obj, "parse_metadata")
		delete(obj, "cpp")
	})
	clone := filepath.Join(t.TempDir(), "other-checkout")
	git(t, repo, "clone", "-q", repo, clone)
	if _, hit, err := PreindexProviderSnapshot(ctx, clone, "test", opts, cache); err != nil || !hit {
		t.Fatalf("clone index: hit=%v err=%v", hit, err)
	}
	desc, err := DescribeSearchStore(ctx, clone, "test", cache, opts)
	if err != nil {
		t.Fatal(err)
	}
	projected, err := loadSearchStore(ctx, desc.Path, desc.EntryDigest)
	if err != nil || projected.ParseMetadata {
		t.Fatalf("projected parse metadata=%v err=%v", projected.ParseMetadata, err)
	}
	write(t, clone, "consumer.go", "package app\nfunc Consumer() int { return 2 }\n")
	overlayCompare(t, clone, cache, opts, 0)
}

func TestRustMarkdownCachedSectionReferences(t *testing.T) {

	repo := cacheTestRepo(t)
	write(t, repo, "guide.md", "# Guide\nSee [details](ref.mdx#foo--bar) and `LedgerAdd`.\n")
	write(t, repo, "ref.mdx", "# Foo Bar\n# Foo  Bar\n")
	write(t, repo, "ledger.go", "package app\nfunc LedgerAdd() int { return 1 }\n")
	ancestorTestCommit(t, repo, "markdown")
	cache := t.TempDir()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	// Both Markdown files arrive as cached symbols. The referenced code
	// changes and is the only file parsed again. Compare with a fresh graph.
	write(t, repo, "ledger.go", "package app\nfunc LedgerAdd() int {\n return 2\n}\n")
	snap, _ := overlayCompare(t, repo, cache, opts, 1)
	targets := map[string]bool{}
	for _, r := range snap.Relations {
		if r.Type == "X-ENTIRE:REFERENCES" && strings.HasSuffix(r.FromID, ":section:Guide") {
			targets[r.ToID] = true
		}
	}
	for _, s := range snap.Symbols {
		if s.FilePath == "ref.mdx" && s.StartLine == 2 || s.FilePath == "ledger.go" && s.Name == "LedgerAdd" {
			if !targets[s.ID] {
				t.Errorf("missing cached reference to %s", s.ID)
			}
		}
	}
	if len(targets) != 2 {
		t.Fatalf("unexpected cached Markdown references: %v", targets)
	}
}

// The public symbol rows in the committed search entry do not contain
// the scope and import facts needed to resolve the edited repository.
func TestBodyOverlayRequiresMatchingFacts(t *testing.T) {
	repo, cache := cacheTestRepo(t), t.TempDir()
	write(t, repo, "other.go", "package app\nfunc Other() { Beta() }\n")
	ancestorTestCommit(t, repo, "source with a caller")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, cache); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "app.go", "package app\n\nfunc Alpha() { Other() }\nfunc Beta() {}\n")
	_, before := overlayCompare(t, repo, cache, opts, 1)
	packs, err := filepath.Glob(filepath.Join(cache, "extraction", "*", "*.pack"))
	if err != nil || len(packs) != 1 {
		t.Fatalf("extraction packs: %v, err=%v", packs, err)
	}
	if err := os.WriteFile(packs[0], []byte("truncated"), 0600); err != nil {
		t.Fatal(err)
	}
	_, after := overlayCompare(t, repo, cache, opts, 0)
	overlayEqual(t, before, after)
}
