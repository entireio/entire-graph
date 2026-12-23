package sem

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestCacheEngineRejectsPreviousRustRevision(t *testing.T) {
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", exe)
	var legacy bytes.Buffer
	writeCacheKeyString(&legacy, "engine", "rust-provider-v6")
	for _, engine := range []string{"go", "rust"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		var key bytes.Buffer
		if err := writeCacheEngine(&key, nil); err != nil {
			t.Fatal(err)
		}
		if engine == "go" && key.Len() != 0 {
			t.Fatal("Go cache keys must remain unchanged")
		}
		if engine == "rust" && (key.Len() == 0 || bytes.Equal(key.Bytes(), legacy.Bytes())) {
			t.Fatal("Rust must miss both Go and pre-fix Rust caches")
		}
	}
}

func TestCacheEngineTracksCompanionContents(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	dir := t.TempDir()
	type keys struct{ records, search string }
	keysFor := func(name, contents string) keys {
		t.Helper()
		path := filepath.Join(dir, name)
		if err := os.WriteFile(path, []byte(contents), 0o755); err != nil {
			t.Fatal(err)
		}
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", path)
		options, err := CaptureProviderCachePolicy(dir, ProviderSnapshotOptions{Profile: ProfileFast})
		if err != nil {
			t.Fatal(err)
		}
		records, err := providerRecordsKey(dir, "local/example", "dev", "commit", "tree", "symbols", options)
		if err != nil {
			t.Fatal(err)
		}
		search, err := searchSnapshotKey(dir, "local/example", "dev", "tree", options)
		if err != nil {
			t.Fatal(err)
		}
		return keys{records, search}
	}

	original := keysFor("engine", "build A")
	replaced := keysFor("engine", "build B")
	if replaced.records == original.records || replaced.search == original.search {
		t.Fatal("replacing the Rust companion in place must invalidate its cache")
	}
	if keysFor("copy", "build A") != original {
		t.Fatal("identical Rust companions should share a cache")
	}
}

// Reads must be isolated even before the Rust engine has built anything.
// The executable is hashed but never run. No Rust build is needed.
func TestCacheEngineIsolation(t *testing.T) {
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", exe)
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	repo, cache := ancestorTestRepo(t), t.TempDir()
	ctx, opts := t.Context(), ancestorTestOptions
	const version = "dev"
	ancestorTestBuildStore(t, repo, cache, version, opts)
	headKey, _, ok := HeadKeyWithoutGit(repo)
	if !ok {
		t.Fatal("expected memoizable HEAD")
	}
	records := []byte("{\"record_type\":\"symbol\"}\n")
	if err := storeProviderRecordsForTest(ctx, repo, version, "tree", "symbols", cache, opts, records, nil); err != nil {
		t.Fatal(err)
	}
	for _, engine := range []string{"", "rust", "go"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		wantHit := engine == "go"
		key, _, ok := HeadKeyWithoutGit(repo)
		if !ok || (key == headKey) != wantHit {
			t.Errorf("engine %q: wrong status line key %q (Go %q)", engine, key, headKey)
		}
		got, _, hit, err := LoadProviderRecords(ctx, repo, version, "tree", "tree", "symbols", cache, opts)
		if err != nil || hit != wantHit || (hit && !bytes.Equal(got, records)) {
			t.Errorf("engine %q: records hit=%v bytes=%q err=%v", engine, hit, got, err)
		}
		_, err = DescribeSearchStore(ctx, repo, version, cache, opts)
		if (wantHit && err != nil) || (!wantHit && !errors.Is(err, ErrSearchStoreMissing)) {
			t.Errorf("engine %q: exact store err=%v", engine, err)
		}
	}
	ancestorTestRefactorCommit(t, repo)
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	if _, err := resolveAncestorSearchStore(ctx, repo, version, cache, opts, 1); refusalReason(err) != "no ancestor store" {
		t.Fatalf("Rust should miss the Go ancestor store, got %v", err)
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	if _, err := resolveAncestorSearchStore(ctx, repo, version, cache, opts, 1); err != nil {
		t.Fatalf("Go should still find its ancestor store: %v", err)
	}
}

func TestRustCacheRoundTrip(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv(searchStoreEnv, "1")
	repo, cache := selectiveFilterFixture(t), t.TempDir()
	write(t, repo, "parse.ts", "function parse(value: string): string;\nfunction parse(value: any) { return value }\n")
	// A guessed name line for a computed field, anonymous bitfield or
	// recovered typedef tag changes the cache without changing public NDJSON.
	write(t, repo, "computed.ts", "interface Node {\n [Property.OWNER]?: string;\n}\n")
	write(t, repo, "flags.c", "typedef\tstruct Flags {\n unsigned :3, ready:1;\n} Alias;\n")
	write(t, repo, "names.cpp", "typedef int\n *\n First,\n Last;\n")
	ancestorTestCommit(t, repo, "overload and declaration names")
	ctx := t.Context()
	const version = "dev"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	cold, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, cache)
	if err != nil || hit {
		t.Fatalf("cold index hit=%v err=%v", hit, err)
	}
	warm, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, cache)
	if err != nil || !hit {
		t.Fatalf("warm index hit=%v err=%v", hit, err)
	}
	focus, focused, hit, err := LoadFocusedProviderSnapshot(ctx, repo, version, opts, cache, false, SnapshotFocus{Names: []string{"Run"}})
	if err != nil || !hit || !focused || len(focus.Symbols) == 0 {
		t.Fatalf("SQLite focus focused=%v hit=%v err=%v", focused, hit, err)
	}
	// Compare the private metadata as well as public records on each read.
	encode := func(view ProviderSnapshot) []byte {
		t.Helper()
		data, err := json.Marshal(newCachedSearchSnapshot(version, view.Header.Commit, view.Header.Tree, opts, view))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	if !bytes.Equal(encode(cold), encode(warm)) {
		t.Fatal("cached snapshot differs from the cold Rust index")
	}
	var first []byte
	opts.OnlyFiles = []string{"alpha/run.go", "alpha/format.go", "beta/helper.go", "parse.ts"}
	for i := range 2 {
		view, hit, err := LoadOrBuildProviderSnapshot(ctx, repo, version, opts, cache, false)
		if err != nil || !hit || len(view.Files) != len(opts.OnlyFiles) {
			t.Fatalf("selective read %d hit=%v files=%d err=%v", i, hit, len(view.Files), err)
		}
		data := encode(view)
		if i == 0 {
			first = data
		} else if !bytes.Equal(first, data) {
			t.Fatal("selective cache reads differ")
		}
	}
}

func TestRustCacheParity(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to run the Rust cache comparison")
	}
	t.Setenv(searchStoreEnv, "1")
	repo, cache := selectiveFilterFixture(t), t.TempDir()
	write(t, repo, "parse.ts", "function parse(value: string): string;\nfunction parse(value: any) { return value }\n")
	// A guessed name line for a computed field, named bitfield or
	// recovered typedef tag changes the cache without changing public NDJSON.
	write(t, repo, "computed.ts", "interface Node {\n [Property.OWNER]?: string;\n}\n")
	write(t, repo, "flags.c", "typedef\tstruct Flags {\n unsigned padding:3, ready:1;\n} Alias;\n")
	write(t, repo, "names.cpp", "typedef int\n *\n First,\n Last;\n")
	ancestorTestCommit(t, repo, "overload and declaration names")
	ctx := t.Context()
	const version = "dev"
	run := func(engine string) []byte {
		t.Helper()
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		opts := ProviderSnapshotOptions{Profile: ProfileFull}
		cold, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, cache)
		if err != nil || hit {
			t.Fatalf("%s: cold index hit=%v err=%v", engine, hit, err)
		}
		warm, hit, err := PreindexProviderSnapshot(ctx, repo, version, opts, cache)
		if err != nil || !hit {
			t.Fatalf("%s: warm index hit=%v err=%v", engine, hit, err)
		}
		focus, focused, hit, err := LoadFocusedProviderSnapshot(ctx, repo, version, opts, cache, false, SnapshotFocus{Names: []string{"Run"}})
		if err != nil || !hit || !focused || len(focus.Symbols) == 0 {
			t.Fatalf("%s: SQLite focus focused=%v hit=%v err=%v", engine, focused, hit, err)
		}
		entries := []cachedSearchSnapshot{
			newCachedSearchSnapshot(version, cold.Header.Commit, cold.Header.Tree, opts, cold),
			newCachedSearchSnapshot(version, warm.Header.Commit, warm.Header.Tree, opts, warm),
			newCachedSearchSnapshot(version, focus.Header.Commit, focus.Header.Tree, opts, focus),
		}
		opts.OnlyFiles = []string{"alpha/run.go", "alpha/format.go", "beta/helper.go", "parse.ts"}
		for i := range 2 {
			view, hit, err := LoadOrBuildProviderSnapshot(ctx, repo, version, opts, cache, false)
			if err != nil || !hit || len(view.Files) != len(opts.OnlyFiles) {
				t.Fatalf("%s: selective read %d hit=%v files=%d err=%v", engine, i, hit, len(view.Files), err)
			}
			entries = append(entries, newCachedSearchSnapshot(version, view.Header.Commit, view.Header.Tree, opts, view))
		}
		data, err := json.Marshal(entries)
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	goData, rustData := run("go"), run("rust")
	if !bytes.Equal(goData, rustData) {
		i := 0
		for i < min(len(goData), len(rustData)) && goData[i] == rustData[i] {
			i++
		}
		t.Fatalf("cache parity at byte %d: Go %s Rust %s", i, goData[max(0, i-60):min(len(goData), i+100)], rustData[max(0, i-60):min(len(rustData), i+100)])
	}
}

// Preserve the original anonymous bitfield case on all cache paths. The
// engines disagree on its diagnostics. Check each unmodified header and
// compare the private symbol records independently of that difference.
func TestRustUnnamedBitfieldCacheParity(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY for Rust cache checks")
	}
	t.Setenv(searchStoreEnv, "1")
	repo, cache := selectiveFilterFixture(t), t.TempDir()
	write(t, repo, "flags.c", "typedef\tstruct Flags {\n unsigned :3, ready:1;\n} Alias;\n")
	ancestorTestCommit(t, repo, "anonymous bitfield")
	ctx := t.Context()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	var baseline [][]byte
	for _, engine := range []string{"go", "rust"} {
		t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
		cold, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", opts, cache)
		if err != nil || hit {
			t.Fatalf("%s cold: hit=%v err=%v", engine, hit, err)
		}
		warm, hit, err := PreindexProviderSnapshot(ctx, repo, "dev", opts, cache)
		if err != nil || !hit {
			t.Fatalf("%s warm: hit=%v err=%v", engine, hit, err)
		}
		focus, focused, hit, err := LoadFocusedProviderSnapshot(ctx, repo, "dev", opts, cache, false, SnapshotFocus{Names: []string{"Flags", "ready"}})
		if err != nil || !hit || !focused || len(focus.Symbols) == 0 {
			t.Fatalf("%s focus: hit=%v focused=%v err=%v", engine, hit, focused, err)
		}
		for i, entry := range []cachedSearchSnapshot{
			newCachedSearchSnapshot("dev", cold.Header.Commit, cold.Header.Tree, opts, cold),
			newCachedSearchSnapshot("dev", warm.Header.Commit, warm.Header.Tree, opts, warm),
			newCachedSearchSnapshot("dev", focus.Header.Commit, focus.Header.Tree, opts, focus),
		} {
			h := entry.Snapshot.Header
			f := h.PartialFailures
			health := h.Completeness.Health
			if engine == "rust" {
				if len(f) != 0 || h.Stats.PartialFailures != 0 || health.Status != "ok" || health.FlaggedFiles != 0 {
					t.Fatalf("Rust cache %d: failures %v health %v", i, f, health)
				}
			} else if len(f) != 1 || f[0].FilePath != "flags.c" || f[0].Code != "E_PARSE_ERROR" || !strings.Contains(f[0].Detail, "missing field_identifier") || h.Stats.PartialFailures != 1 || health.FlaggedFiles != 1 || health.Languages["C"].FlaggedFiles != 1 {
				t.Fatalf("Go cache %d: failures %v health %v", i, f, health)
			}
			data, err := json.Marshal(entry.Snapshot.Symbols)
			if err != nil {
				t.Fatal(err)
			}
			if engine == "go" {
				baseline = append(baseline, data)
			} else if !bytes.Equal(baseline[i], data) {
				t.Fatalf("different cached symbols in view %d", i)
			}
		}
	}
}
