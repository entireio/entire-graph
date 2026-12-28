package sem

import (
	"context"
	"database/sql"
	"errors"
	"reflect"
	"testing"
	"time"
)

// Exercise the actual on-demand operations without the eager retry so a
// broken optimization cannot hide behind an equivalent public response.
func TestLazySearchGraphQueries(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, dir := t.TempDir(), t.TempDir()
	sharedCacheFixture(t, repo)
	write(t, repo, "ledger/unrelated_test.go", "package ledger\nfunc TestUnrelated() {}\n")
	write(t, repo, "ledger/import_test.go", "package ledger\nfunc TestNormalize() { normalize(\"x\") }\n")
	write(t, repo, "ledger/ledger_test.go", "package ledger\nfunc TestLedger() {}\n")
	ancestorTestCommit(t, repo, "exercise test discovery")
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	const version = "lazy"
	ctx := t.Context()
	full, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir)
	if err != nil {
		t.Fatal(err)
	}
	preload, hit, err := loadSearchPreindex(ctx, repo, version, opts, dir, true)
	if err != nil || !hit || preload.store == nil {
		t.Fatalf("hit %v, err %v", hit, err)
	}
	defer preload.store.db.Close()
	preload.store.db.SetMaxOpenConns(1)
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	g := &lazySearchGraph{ctx: ctx, store: preload.store, pool: newSnapshotStrings(full.Files), groups: map[string][]SymbolRecord{}}
	index := &searchSymbolIndex{lazy: g, byID: map[string]int{}}
	chunk, err := index.chunk([]string{"ledger/ledger.go"}, nil)
	if err != nil || len(chunk) != 1 {
		t.Fatalf("chunk size %d, err %v", len(chunk), err)
	}
	var normalize, audit, testNormalize SymbolRecord
	for _, s := range full.Symbols {
		switch s.Name {
		case "normalize":
			normalize = s
		case "Audit":
			audit = s
		case "TestNormalize":
			testNormalize = s
		}
	}
	if normalize.ID == "" || audit.ID == "" {
		t.Fatal("missing fixture symbols")
	}
	index.retain(normalize.ID)
	if _, err := index.chunk([]string{"web/client.ts"}, nil); err != nil {
		t.Fatal(err)
	}
	if len(index.rows) != 1 || !reflect.DeepEqual(index.rows[0], normalize) {
		t.Fatal("retained more than the matching lexical symbol or lost private fields")
	}
	found := false
	for s := range index.matching("name_fold", map[string]bool{"NORMALIZE": true}) {
		if s.ID != normalize.ID {
			continue
		}
		// Nested lookups must not deadlock on the single pinned connection.
		got, ok := index.lookup(audit.ID)
		if !ok || !reflect.DeepEqual(got, audit) {
			t.Fatalf("nested lookup failed: %v", g.err)
		}
		found = true
		break
	}
	if !found || g.err != nil {
		t.Fatalf("name lookup failed: %v", g.err)
	}
	eager, err := indexSearchSymbols(ctx, full.Symbols, nil)
	if err != nil {
		t.Fatal(err)
	}
	ids := map[string]bool{}
	for _, s := range full.Symbols {
		ids[s.ID] = true
	}
	var expected []RelationRecord
	for _, r := range full.Relations {
		if ids[r.FromID] || ids[r.ToID] {
			expected = append(expected, r)
		}
	}
	if got := g.incident(ids); !reflect.DeepEqual(got, expected) {
		t.Fatalf("relation order, fields or multiplicity changed: %d vs %d (%v)", len(got), len(expected), g.err)
	}
	// A production name hit must not pull in all its callers. Explicit
	// TESTS relations are available even without a test-shaped name.
	for _, direct := range []bool{true, false} {
		names := map[string]bool{testNormalize.ID: direct, normalize.ID: false}
		sawCall := false
		for _, r := range g.testNameRelations(names) {
			if r.FromID != testNormalize.ID || r.ToID != normalize.ID || r.TargetKind != "symbol" {
				t.Fatalf("unrelated edge returned for test names: %+v", r)
			}
			sawCall = sawCall || r.Type == "CALLS"
		}
		if g.err != nil || sawCall != direct {
			t.Fatalf("direct=%t saw call=%t error=%v", direct, sawCall, g.err)
		}
	}
	// The lazy reader must return one overflow row, in the same order
	// as a full read. Use a small budget on this real SQLite fixture.
	if len(expected) < 3 {
		t.Fatal("fixture must exceed the incident limit")
	}
	if rows := g.incidentLimit(ids, 2); !reflect.DeepEqual(rows, expected[:2]) {
		t.Fatalf("limited incident read: %d rows, %v", len(rows), g.err)
	}
	var pool []searchCandidate
	for id := range ids {
		pool = append(pool, searchCandidate{score: 1, result: SearchResult{SymbolID: id}})
	}
	before := append([]searchCandidate(nil), pool...)
	diag, err := rerankWithRelationLimit(ctx, pool, buildSearchQuery("flux"), ProviderSnapshot{}, g, true, 1)
	if err != nil || diag.Fallback != "input_relation_bound" || diag.InputRelations != 2 || !reflect.DeepEqual(before, pool) {
		t.Fatalf("lazy overflow: %+v, %v", diag, err)
	}
	boosts := map[string]float64{}
	g.boosts(ids, boosts)
	if boosts[normalize.ID] == 0 || !reflect.DeepEqual(boosts, searchGraphCallerBoosts(full.Relations, eager)) {
		t.Fatalf("global caller boosts differ: %+v (%v)", boosts, g.err)
	}
	g.tests([]SymbolRecord{{FilePath: "ledger/ledger.go", Name: "Add"}}, full.Files)
	if len(g.groups["ledger/ledger_test.go"]) == 0 || len(g.groups["ledger/import_test.go"]) != 0 {
		t.Fatalf("expected only the mirror for a short anchor: %v", g.err)
	}
	g.tests([]SymbolRecord{normalize}, full.Files)
	if len(g.groups["ledger/import_test.go"]) == 0 || len(g.groups["ledger/unrelated_test.go"]) != 0 {
		t.Fatalf("unexpected test hydration: %v", g.err)
	}
	cancel()
	g.incident(ids)
	if !errors.Is(g.err, context.Canceled) {
		t.Fatalf("missing cancellation: %v", g.err)
	}
}

// A corrupt row reached during scoring must discard the whole attempt.
// Counting probes also catches quietly bypassing lazy reads in production.
func TestLazySearchGraphRetriesCorruptRow(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, dir := t.TempDir(), t.TempDir()
	sharedCacheFixture(t, repo)
	const version = "lazy"
	ctx := t.Context()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil {
		t.Fatal(err)
	}
	store, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil {
		t.Fatal(err)
	}
	query := func(probes int) string {
		t.Helper()
		n := 0
		got, err := SearchRepository(ctx, repo, version, "normalize", SearchOptions{Profile: ProfileFull, IndexAllFiles: true, CacheDir: dir, afterPreindexLoad: func() { n++ }})
		if err != nil || !got.Stats.IndexCacheHit || n != probes {
			t.Fatalf("probes=%d want %d hit=%v err=%v", n, probes, got.Stats.IndexCacheHit, err)
		}
		return strippedSearchJSON(t, got)
	}
	expected := query(1)
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(store.Path)+"?mode=rw")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec("UPDATE symbols SET record='{' WHERE name='normalize'"); err != nil {
		t.Fatal(err)
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	if query(2) != expected {
		t.Fatal("corrupt store changed query output after eager retry")
	}
}

// Older v5 projections are semantically valid, but cannot provide cheap
// per-chunk lookups. A same-named unusable index is equivalent to none.
func TestLazySearchGraphRequiresUsableIndexes(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo, dir := t.TempDir(), t.TempDir()
	sharedCacheFixture(t, repo)
	const version = "indexes"
	ctx := t.Context()
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	if _, _, err := PreindexProviderSnapshot(ctx, repo, version, opts, dir); err != nil {
		t.Fatal(err)
	}
	store, err := DescribeSearchStore(ctx, repo, version, dir, opts)
	if err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(store.Path)+"?mode=rw")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	reader := &searchSelectionStore{db: db}
	if !reader.supportsBatchedSearch(ctx) {
		t.Fatal("fresh v5 store cannot serve lazy queries")
	}
	query := func() string {
		t.Helper()
		n := 0
		got, err := SearchRepository(ctx, repo, version, "normalize", SearchOptions{Profile: ProfileFull, IndexAllFiles: true, CacheDir: dir, afterPreindexLoad: func() { n++ }})
		if err != nil || !got.Stats.IndexCacheHit || n != 1 {
			t.Fatalf("expected one cache hit, probes=%d hit=%v err=%v", n, got.Stats.IndexCacheHit, err)
		}
		return strippedSearchJSON(t, got)
	}
	expected := query()
	for _, tc := range []struct{ name, ddl string }{
		{"older v5", "DROP INDEX symbols_file_path"},
		{"wrong leading column", "DROP INDEX symbols_file_path; CREATE INDEX symbols_file_path ON symbols(kind,file_path)"},
		{"partial", "DROP INDEX symbols_file_path; CREATE INDEX symbols_file_path ON symbols(file_path) WHERE kind='function'"},
		{"wrong collation", "DROP INDEX symbols_file_path; CREATE INDEX symbols_file_path ON symbols(file_path COLLATE NOCASE)"},
		{"missing reverse index", "DROP INDEX relations_to"},
		{"missing name index", "DROP INDEX symbols_name_fold"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if _, err := db.Exec(tc.ddl); err != nil {
				t.Fatal(err)
			}
			if reader.supportsBatchedSearch(ctx) {
				t.Fatal("accepted unusable index")
			}
			if query() != expected {
				t.Fatal("eager fallback changed the warm query")
			}
			if _, err := db.Exec("DROP INDEX IF EXISTS symbols_file_path; CREATE INDEX symbols_file_path ON symbols(file_path); CREATE INDEX IF NOT EXISTS relations_to ON relations(to_id); CREATE INDEX IF NOT EXISTS symbols_name_fold ON symbols(name_fold)"); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestLazySearchGraphSkipsShortTestNameProbes(t *testing.T) {
	// This table-less database fails any attempted test-symbol scan.
	db, err := sql.Open("sqlite", ":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	g := &lazySearchGraph{ctx: t.Context(), store: &searchSelectionStore{db: db}, groups: map[string][]SymbolRecord{}}
	g.tests([]SymbolRecord{{FilePath: "ledger/ledger.go", Name: "Add"}}, []FileRecord{{Path: "ledger/unrelated_test.go"}})
	if g.err != nil || len(g.loaded) != 0 {
		t.Fatalf("scanned unrelated tests for a three-letter anchor: %v", g.err)
	}
}
