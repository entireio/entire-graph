package sem

import (
	"database/sql"
	"fmt"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"unsafe"
)

// Compare the two derivations directly. A successful fallback to the full
// loader must not mask a broken or inadvertently disabled selective path.
func TestSearchStoreSelectionMatchesCompleteDerivation(t *testing.T) {
	ctx := t.Context()
	source := t.TempDir()
	sharedCacheFixture(t, source)
	var bulk strings.Builder
	bulk.WriteString("package bulk\n")
	for i := range 1025 {
		fmt.Fprintf(&bulk, "func Bulk%d() {}\n", i)
	}
	write(t, source, "bulk/items.go", bulk.String())
	ancestorTestCommit(t, source, "enough symbols for a second batch")
	clone := filepath.Join(t.TempDir(), "short-history")
	git(t, source, "clone", "--quiet", "--no-local", "--depth=1", source, clone)
	git(t, clone, "config", "user.name", "Graph Test")
	git(t, clone, "config", "user.email", "graph@example.com")
	ancestorTestCommit(t, clone, "same tree other commit")
	for _, profile := range []Profile{ProfileFull, ProfileFast, ProfileSyntaxOnly} {
		t.Run(string(profile), func(t *testing.T) {
			t.Setenv(searchStoreEnv, "1")
			dir := t.TempDir()
			options := ProviderSnapshotOptions{Profile: profile}
			const version = "selective-store"
			full, _, err := PreindexProviderSnapshot(ctx, source, version, options, dir)
			if err != nil {
				t.Fatal(err)
			}
			for _, repo := range []string{source, clone} {
				preload, hit, err := loadSearchPreindex(ctx, repo, version, options, dir, true)
				if err != nil || !hit || preload.store == nil {
					t.Fatalf("store preload hit=%v err=%v", hit, err)
				}
				defer preload.store.db.Close()
				if len(preload.snapshot.Symbols) != 0 || len(preload.snapshot.Externals) != 0 {
					t.Fatal("preselection materialized graph records")
				}
				for _, edge := range preload.snapshot.Relations {
					if edge.Type != "FILE_CHANGES_WITH" {
						t.Fatalf("materialized %s before selection", edge.Type)
					}
				}
				complete, ok, err := loadCachedCompleteSearchSnapshot(ctx, repo, version, options, dir)
				if err != nil || !ok {
					t.Fatalf("full load hit=%v err=%v", ok, err)
				}
				if repo == clone && (complete.Header.RepoKey == full.Header.RepoKey || complete.Header.Commit == full.Header.Commit) {
					t.Fatal("fixture lost namespace or commit drift")
				}
				if !reflect.DeepEqual(preload.snapshot.Header, complete.Header) {
					t.Fatal("preselection header disagrees with full load")
				}
				for _, files := range [][]string{
					{"ledger/ledger.go", "ledger/audit.go", "ledger/flow.go"},
					{"ledger/ledger.go", "ledger/flow.go", "bulk/items.go", "web/client.ts", "assets/bundle.js"},
					{"assets/bundle.js"},
				} {
					selected := options
					selected.OnlyFiles = files
					want, err := selectiveSearchSnapshotFromFull(ctx, repo, version, selected, complete)
					if err != nil {
						t.Fatal(err)
					}
					got, err := deriveSelectiveSearchSnapshot(ctx, repo, version, selected, preload.snapshot, preload.store)
					if err != nil {
						t.Fatal(err)
					}
					if !reflect.DeepEqual(got, want) {
						t.Fatalf("repo %s files %v: headers equal=%v files equal=%v symbols equal=%v externals equal=%v relations: %s", repo, files, reflect.DeepEqual(got.Header, want.Header), reflect.DeepEqual(got.Files, want.Files), reflect.DeepEqual(got.Symbols, want.Symbols), reflect.DeepEqual(got.Externals, want.Externals), firstRelationDifference(got.Relations, want.Relations))
					}
					checkSelectionStringReuse(t, got)
				}
			}
		})
	}
}

// DeepEqual pins values. Check backing storage separately to catch a
// regression that puts one copy of each endpoint back into every edge.
func checkSelectionStringReuse(t *testing.T, view ProviderSnapshot) {
	t.Helper()
	paths, ids := make(map[string]string), make(map[string]string)
	kinds := make(map[string]string)
	for _, file := range view.Files {
		paths[file.Path], ids[file.ID] = file.Path, file.ID
	}
	check := func(value string, pool map[string]string) {
		t.Helper()
		if original, ok := pool[value]; ok && unsafe.StringData(value) != unsafe.StringData(original) {
			t.Fatalf("selected value %q was duplicated", value)
		}
	}
	for _, symbol := range view.Symbols {
		check(symbol.FilePath, paths)
		check(symbol.Kind, kinds)
		kinds[symbol.Kind] = symbol.Kind
		ids[symbol.ID] = symbol.ID
	}
	// Syntax-only reconstructs its structural edges from scratch and does
	// not decode any stored relation rows.
	if view.Header.Profile == string(ProfileSyntaxOnly) {
		return
	}
	for _, edge := range view.Relations {
		check(edge.FromID, ids)
		check(edge.ToID, ids)
		for _, evidence := range edge.Evidence {
			check(evidence.FilePath, paths)
		}
	}
}

// Pin the public output including no-hit telemetry, full diagnostics, ranking
// and cache-hit status against the authoritative compressed snapshot.
func TestSearchStoreSelectionParityAndFallback(t *testing.T) {
	repo := t.TempDir()
	sharedCacheFixture(t, repo)
	ctx := t.Context()
	dir := t.TempDir()
	t.Setenv(searchStoreEnv, "1")
	const version = "selective-query"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	full, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir)
	if err != nil {
		t.Fatal(err)
	}
	query := func(term string, all bool, enabled string) SearchResponse {
		t.Helper()
		t.Setenv(searchStoreEnv, enabled)
		got, err := SearchRepository(ctx, repo, version, term, SearchOptions{Profile: opts.Profile, CacheDir: dir, IndexAllFiles: all})
		if err != nil || !got.Stats.IndexCacheHit {
			t.Fatalf("query %q: hit=%v err=%v", term, got.Stats.IndexCacheHit, err)
		}
		return got
	}
	check := func(term string, all bool) SearchResponse {
		t.Helper()
		want := query(term, all, "0")
		got := query(term, all, "1")
		if strippedSearchJSON(t, got) != strippedSearchJSON(t, want) {
			t.Fatalf("store and compressed results differ for %q: got %+v want %+v", term, got.Stats, want.Stats)
		}
		return got
	}
	if miss := check("quokka zanzibar", false); len(miss.Results) != 0 || miss.Stats.SymbolsConsidered != len(full.Symbols) || len(miss.PartialFailures) == 0 {
		t.Fatalf("missing no-hit diagnostics: %+v", miss)
	}
	if narrow := check("normalize", false); len(narrow.Results) == 0 || narrow.Stats.FilesIndexed >= len(full.Files) {
		t.Fatalf("expected selective hit: %+v", narrow.Stats)
	}
	check("entry ledger format client", false)
	check("ledger", true)
	descriptor, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(descriptor.Path)+"?mode=rw")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := db.Exec("UPDATE symbols SET record='{' WHERE name='normalize'"); err != nil {
		t.Fatal(err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	check("normalize", false)
}

func TestSearchSymbolGroupsBorrowOnlyContiguousRuns(t *testing.T) {
	symbols := []SymbolRecord{
		{FilePath: "a.go", Name: "A"},
		{FilePath: "b.go", Name: "B"},
		{FilePath: "b.go", Name: "C"},
		{FilePath: "a.go", Name: "D"},
	}
	groups, err := searchSymbolGroups(t.Context(), symbols)
	if err != nil {
		t.Fatal(err)
	}
	if got := groups["a.go"]; len(got) != 2 || got[0].Name != "A" || got[1].Name != "D" {
		t.Fatalf("interleaved symbols out of order: %+v", got)
	}
	if got := groups["b.go"]; len(got) != 2 || &got[0] != &symbols[1] || got[0].Name != "B" || cap(got) != len(got) {
		t.Fatalf("contiguous group copied or overwritten: %+v", got)
	}
}
