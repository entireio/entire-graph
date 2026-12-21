package sem

import (
	"fmt"
	"reflect"
	"runtime"
	"slices"
	"testing"
)

// Compare all-files queries with the same warm graph served from compressed
// records (eager) and from SQLite. The fixture has duplicate short names,
// cross-file callers, co-change history and a minified file.
func TestSearchWarmFullParity(t *testing.T) {
	// Force at least two 64-file scoring batches even on high-core hosts.
	previous := runtime.GOMAXPROCS(2)
	defer runtime.GOMAXPROCS(previous)
	repo, dir := t.TempDir(), t.TempDir()
	sharedCacheFixture(t, repo)
	write(t, repo, "ledger/import.go", `package ledger
func ImportEntry(value string) string { return normalize(value) }
func Preview(value string) string { return normalize(value) }
`)
	write(t, repo, "other/normalize.go", `package other
func normalize(value string) string { return value }
`)
	for i := range 65 {
		write(t, repo, fmt.Sprintf("tokens/entry%02d.go", i), fmt.Sprintf("package tokens\nconst Entry%d = %d\n", i, i))
	}
	write(t, repo, "tokens/zz.go", "package tokens\nconst LedgerEntry = \"deferredterm\"\n")
	ancestorTestCommit(t, repo, "duplicate names and cross-file callers")
	t.Setenv(searchStoreEnv, "1")
	const version = "warm-full"
	opts := ProviderSnapshotOptions{Profile: ProfileFull}
	full, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
	if err != nil || hit {
		t.Fatalf("preindex hit=%v err=%v", hit, err)
	}
	if _, err := DescribeSearchStore(t.Context(), repo, version, dir, opts); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		term   string
		budget int
		deep   bool
	}{
		{"normalize", 0, false},
		{"ledger entry normalize deferredterm impossibleword", 1200, true},
		{"ImportEntry", 4096, false},
		{"quokka zanzibar", 4096, false},
	} {
		t.Run(tc.term, func(t *testing.T) {
			run := func(store string, cold bool) SearchResponse {
				t.Helper()
				t.Setenv(searchStoreEnv, store)
				got, err := SearchRepository(t.Context(), repo, version, tc.term, SearchOptions{
					Profile: ProfileFull, CacheDir: dir, DisableCache: cold, IndexAllFiles: true, TopK: 12,
					MaxContextBytes: tc.budget, Deep: tc.deep, OmitVerifyCommand: true,
				})
				if err != nil || got.Stats.IndexCacheHit == cold {
					t.Fatalf("store=%s cold=%v hit=%v err=%v", store, cold, got.Stats.IndexCacheHit, err)
				}
				return got
			}
			eager := run("0", false)
			warm := run("1", false)
			if strippedSearchJSON(t, warm) != strippedSearchJSON(t, eager) {
				t.Fatalf("warm response differs from compressed snapshot: SQLite stats %+v, eager stats %+v", warm.Stats, eager.Stats)
			}
			// A cold build independently scores source. Cold preselection can
			// read more files than warm Git grep, so compare just the ranking.
			cold := run("0", true)
			if !reflect.DeepEqual(warm.Results, cold.Results) {
				t.Fatal("warm results differ from cold scoring")
			}
			if warm.Stats.SymbolsConsidered != len(full.Symbols) || len(warm.PartialFailures) == 0 {
				t.Fatalf("lost complete inventory or diagnostics: %+v", warm.Stats)
			}
			switch tc.term {
			case "normalize":
				if len(warm.Results) < 2 || warm.Results[0].FilePath != "ledger/ledger.go" ||
					warm.Results[1].FilePath != "other/normalize.go" || warm.Results[0].SymbolNameLine == 0 ||
					!slices.Contains(warm.Results[0].Signals, "graph:callers") {
					t.Fatalf("expected the called definition ahead of its namesake: %+v", warm.Results)
				}
				// Audit has no lexical match. It must still be reachable
				// through Add, even if grep omitted its file.
				if !slices.ContainsFunc(warm.Results, func(r SearchResult) bool {
					return r.SymbolName == "Audit" && slices.Contains(r.Signals, "graph:incoming")
				}) {
					t.Fatal("missing cross-file caller outside lexical hits")
				}
			case "ledger entry normalize deferredterm impossibleword":
				if warm.Stats.FilesIndexed <= 64 || warm.Stats.SparseCandidates == 0 || warm.Stats.ResultsDropped == 0 || warm.Stats.ResultBytes > tc.budget {
					t.Fatalf("expected sparse scoring and budget pruning: %+v", warm.Stats)
				}
			case "quokka zanzibar":
				if len(warm.Results) != 0 {
					t.Fatal("expected a miss")
				}
			}
		})
	}
}
