package sem

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"fmt"
	"math"
	"path/filepath"
	"reflect"
	"slices"
	"testing"
)

func TestGraphRankNumerics(t *testing.T) {
	// With restart at A and A -> B, B returns all its mass to A either
	// through a cycle or redistribution of dangling mass: B = .75 A.
	for _, tc := range []struct {
		name  string
		seeds []float64
		edges []graphRankTransition
		want  []float64
	}{
		{"cycle", []float64{1, 0}, []graphRankTransition{{0, 1, 1}, {1, 0, 1}}, []float64{4.0 / 7, 3.0 / 7}},
		{"dangling", []float64{5, 0}, []graphRankTransition{{0, 1, 1}}, []float64{4.0 / 7, 3.0 / 7}},
		{"isolated", []float64{1, 2, 1}, nil, []float64{.25, .5, .25}},
		{"weighted", []float64{1, 0, 0}, []graphRankTransition{{0, 1, .75}, {0, 2, .25}}, []float64{4.0 / 7, 9.0 / 28, 3.0 / 28}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			d := new(SearchRankingDiagnostics)
			got, err := personalizedPageRank(t.Context(), tc.seeds, tc.edges, d)
			if err != nil || d.Fallback != "" || len(got) != len(tc.want) {
				t.Fatalf("scores %v diagnostics %+v, error %v", got, d, err)
			}
			sum := 0.0
			for i, value := range got {
				sum += value
				if math.Abs(value-tc.want[i]) > graphRankTolerance {
					t.Errorf("got %v, want %v", got, tc.want)
				}
			}
			if math.Abs(sum-1) > 1e-12 {
				t.Fatalf("mass %v", sum)
			}
		})
	}
	for _, seeds := range [][]float64{nil, {0, 0}} {
		d := new(SearchRankingDiagnostics)
		got, err := personalizedPageRank(t.Context(), seeds, nil, d)
		if got != nil || err != nil || d.Fallback != "no_positive_seeds" {
			t.Fatalf("empty seeds: %v %+v %v", got, d, err)
		}
	}
}

func TestGraphRankHub(t *testing.T) {
	seeds := make([]float64, 1001)
	var edges []graphRankTransition
	for i := 1; i < len(seeds); i++ {
		seeds[i] = 1
		edges = append(edges, graphRankTransition{i, 0, 1}, graphRankTransition{0, i, .5})
	}
	got, err := personalizedPageRank(t.Context(), seeds, edges, new(SearchRankingDiagnostics))
	if err != nil || len(got) != len(seeds) || math.Abs(got[0]-3.0/7) > graphRankTolerance {
		t.Fatalf("hub rank failed: %v %v", got, err)
	}
	for _, leaf := range got[1:] {
		if math.Abs(leaf-4.0/7000) > graphRankTolerance {
			t.Fatalf("leaf rank %v", leaf)
		}
	}
}

func TestGraphRankEdges(t *testing.T) {
	index := map[string]int{"a": 0, "b": 1, "c": 2}
	edges := []RelationRecord{
		{Type: "CALLS", FromID: "a", ToID: "b", Confidence: .75},
		{Type: "PARAM_TYPE", FromID: "b", ToID: "c", Confidence: .8},
	}
	edges = append(edges, edges[0], edges[1],
		RelationRecord{Type: "USES_TYPE", FromID: "b", ToID: "c", Confidence: .7},
		RelationRecord{Type: "CALLS", FromID: "c", ToID: "outside", Confidence: 1},
		RelationRecord{Type: "CALLS", FromID: "c", ToID: "a", Confidence: math.NaN()})
	for _, kind := range []string{"FILE_CHANGES_WITH", "SIMILAR_TO", "CONTAINS", "EXTENDS"} {
		edges = append(edges, RelationRecord{Type: kind, FromID: "a", ToID: "c", Confidence: 1})
	}
	want := []graphRankTransition{{0, 1, .75}, {1, 0, .375}, {1, 2, .4}, {2, 1, .2}}
	for range 2 {
		got, exceeded, err := graphRankTransitions(t.Context(), index, edges)
		if err != nil || exceeded || !slices.Equal(got, want) {
			t.Fatalf("eligible edges: got %v, err %v", got, err)
		}
		slices.Reverse(edges)
	}
}

func TestGraphRankReranksOnlyCandidates(t *testing.T) {
	pool := []searchCandidate{
		{score: 10, result: SearchResult{SymbolID: "incidental", FilePath: "a.go"}},
		{score: 9.9, result: SearchResult{SymbolID: "center", FilePath: "b.go"}},
		{score: 9, result: SearchResult{SymbolID: "caller", FilePath: "c.go"}},
		{score: 9, result: SearchResult{SymbolID: "type", FilePath: "d.go"}},
	}
	snapshot := ProviderSnapshot{Relations: []RelationRecord{
		{Type: "CALLS", FromID: "caller", ToID: "center", Confidence: 1},
		{Type: "RETURNS_TYPE", FromID: "center", ToID: "type", Confidence: .9},
		{Type: "ASYNC_CALLS", FromID: "outside", ToID: "incidental", Confidence: 1},
	}}
	d, err := rerankSearchCandidates(t.Context(), pool, buildSearchQuery("flux vortex"), snapshot, nil, true)
	if err != nil || d.Fallback != "" || d.Nodes != 4 || d.Transitions != 4 || pool[0].result.SymbolID != "center" {
		t.Fatalf("unexpected ranking %+v %+v %v", d, pool, err)
	}
	for _, c := range pool {
		r := c.result.Ranking
		if r == nil || r.Combined != .8*r.Lexical+.2*r.Graph || c.score != 10*r.Combined {
			t.Fatalf("blend mismatch: %+v", c)
		}
	}
}

func TestGraphRankPreservesFallback(t *testing.T) {
	candidates := make([]searchCandidate, 102)
	var dense []RelationRecord
	for i := range candidates {
		id := fmt.Sprint(i)
		candidates[i] = searchCandidate{score: 1, result: SearchResult{FilePath: "src/" + id + ".go", SymbolID: id}}
		for j := 0; j < i; j++ {
			dense = append(dense, RelationRecord{Type: "CALLS", FromID: id, ToID: fmt.Sprint(j), Confidence: 1})
		}
	}
	incident := make([]RelationRecord, graphRankRelationLimit+1)
	for i := range incident {
		incident[i].FromID = "0"
	}
	for _, tc := range []struct {
		reason, query string
		pool          []searchCandidate
		relations     []RelationRecord
	}{
		{"candidate_bound", "flux", make([]searchCandidate, graphRankCandidateLimit+1), nil},
		{"input_relation_bound", "flux", candidates, incident},
		{"transition_bound", "flux", candidates, dense},
	} {
		before := slices.Clone(tc.pool)
		d, err := rerankSearchCandidates(t.Context(), tc.pool, buildSearchQuery(tc.query), ProviderSnapshot{Relations: tc.relations}, nil, true)
		if err != nil || d.Fallback != tc.reason || !reflect.DeepEqual(before, tc.pool) {
			t.Fatalf("want unchanged %s, got %+v %v", tc.reason, d, err)
		}
	}
}

// Exercise uncached, cold and warm searches on one checkout. Include
// tied scores and disconnected symbols. Compare the complete result records
// and ranking diagnostics byte for byte, excluding query latency/cache stats.
func TestGraphRankSearchParity(t *testing.T) {
	t.Setenv(searchStoreEnv, "1")
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Rank Test")
	git(t, repo, "config", "user.email", "rank@example.invalid")
	writeFile(t, repo, "one.go", "package sample\nfunc Caller() int { /* flux vortex */ return Callee() }\n")
	writeFile(t, repo, "two.go", "package sample\nfunc Callee() int { /* flux vortex */ return 42 }\n")
	writeFile(t, repo, "three.go", "package sample\nfunc Runner() int { /* flux vortex */ return Callee() }\n")
	writeFile(t, repo, "four.go", "package sample\nfunc Worker() int { /* flux vortex */ return 45 }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			var expected []byte
			options := SearchOptions{Profile: profile, CacheDir: t.TempDir(), IndexAllFiles: true, Ranking: "graph", RankingComponents: true}
			for _, mode := range []string{"uncached", "cold", "warm"} {
				options.DisableCache = mode == "uncached"
				response, err := SearchRepository(t.Context(), repo, "test", "flux vortex", options)
				if err != nil {
					t.Fatal(err)
				}
				if err := response.Validate(); err != nil {
					t.Fatal(err)
				}
				d, results := response.Stats.Ranking, response.Results
				if d == nil || len(results) != 4 || response.Stats.IndexCacheHit != (mode == "warm") {
					t.Fatalf("%s unexpected response %+v, %d hits", mode, response.Stats, len(results))
				}
				if profile == ProfileSyntaxOnly {
					if d.Fallback != "no_candidate_edges" || results[0].Ranking != nil {
						t.Fatalf("syntax %+v", d)
					}
				} else if d.Fallback != "" || d.Transitions != 4 || results[0].Ranking == nil || results[0].SymbolName != "Callee" || results[1].Score != results[2].Score || results[1].FilePath != "one.go" || results[2].FilePath != "three.go" {
					t.Fatalf("unexpected graph ranking %+v %+v", d, results)
				}
				encoded, err := json.Marshal([]any{d, results})
				if err != nil {
					t.Fatal(err)
				}
				if expected == nil {
					expected = encoded
				}
				if !bytes.Equal(expected, encoded) {
					t.Fatalf("%s differs: got %s, want %s", mode, encoded, expected)
				}
			}
		})
	}
}

func TestGraphRankWorkLimitParity(t *testing.T) {
	repo := t.TempDir()
	var source bytes.Buffer
	source.WriteString("package sample\n")
	for i := 0; i <= graphRankCandidateLimit; i++ {
		fmt.Fprintf(&source, "func F%d() int { /* flux vortex */ return %d }\n", i, i)
	}
	writeFile(t, repo, "large.go", source.String())
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		opts := SearchOptions{Profile: profile, Worktree: true, DisableCache: true, RankingComponents: true}
		current, err := SearchRepository(t.Context(), repo, "test", "flux vortex", opts)
		if err != nil {
			t.Fatal(err)
		}
		opts.Ranking = "graph"
		got, err := SearchRepository(t.Context(), repo, "test", "flux vortex", opts)
		if err != nil {
			t.Fatal(err)
		}
		if got.Stats.Ranking == nil || got.Stats.Ranking.Fallback != "candidate_bound" || len(current.Results) == 0 || !reflect.DeepEqual(got.Results, current.Results) {
			t.Fatalf("%s fallback differs from current: %+v", profile, got.Stats.Ranking)
		}
	}
}

func TestGraphRankPinsOnlyExactMatches(t *testing.T) {
	for _, query := range []string{"flux", "edit src/main.go", "main.go", "./src/main.go", "./.config.go"} {
		pool := []searchCandidate{
			{score: 11, result: SearchResult{SymbolID: "exact", FilePath: "src/main.go"}},
			{score: 10, result: SearchResult{SymbolID: "incidental"}},
			{score: 9.9, result: SearchResult{SymbolID: "center"}},
			{score: 9, result: SearchResult{SymbolID: "caller"}},
			{score: 9, result: SearchResult{SymbolID: "type"}},
		}
		if query == "./.config.go" {
			pool[0].result.FilePath = ".config.go"
		}
		if query == "flux" {
			pool[0].result.Signals = []string{"exact-symbol"}
		}
		relations := make([]RelationRecord, graphRankRelationLimit+1)
		relations[0] = RelationRecord{Type: "CALLS", FromID: "caller", ToID: "center", Confidence: 1}
		relations[1] = RelationRecord{Type: "RETURNS_TYPE", FromID: "center", ToID: "type", Confidence: 1}
		d, err := rerankSearchCandidates(t.Context(), pool, buildSearchQuery(query), ProviderSnapshot{Relations: relations}, nil, true)
		applyDeferredGraphRank(pool, buildSearchQuery(query))
		if err != nil || d.Fallback != "" || d.InputRelations != 2 || pool[0].result.SymbolID != "exact" || pool[1].result.SymbolID != "center" || pool[0].score != 11 || pool[1].score != 10 || selectDiverseCandidates(pool, 1, 1)[0].result.SymbolID != "exact" {
			t.Fatalf("query %s: %+v, %v, pool=%+v", query, d, err, pool)
		}
	}
}

func TestGraphRankPinsThroughDiversity(t *testing.T) {
	// Promoting center before selection would exhaust the exact result's
	// file quota or penalize it for sharing a basename, dropping it at k=2.
	snapshot := ProviderSnapshot{Relations: []RelationRecord{
		{Type: "CALLS", FromID: "caller", ToID: "center", Confidence: 1},
		{Type: "RETURNS_TYPE", FromID: "center", ToID: "type", Confidence: 1},
	}}
	for _, tc := range []struct {
		query, centerPath string
		diagnostics       bool
	}{
		{"exact", "src/shared.go", true},
		{"src/shared.go", "other/shared.go", false},
	} {
		t.Run(tc.query, func(t *testing.T) {
			q := buildSearchQuery(tc.query)
			pool := []searchCandidate{
				{score: 10, result: SearchResult{SymbolID: "initial", FilePath: "initial.go"}},
				{score: 9.9, result: SearchResult{SymbolID: "exact", FilePath: "src/shared.go", StartLine: 1, EndLine: 1}},
				{score: 9.8, result: SearchResult{SymbolID: "center", FilePath: tc.centerPath, StartLine: 5, EndLine: 5}},
				{score: 9, result: SearchResult{SymbolID: "caller", FilePath: "caller.go"}},
				{score: 9, result: SearchResult{SymbolID: "type", FilePath: "type.go"}},
			}
			if tc.query == "exact" {
				pool[1].result.Signals = []string{"exact-symbol"}
			}
			baseline := selectSearchCandidates(pool, q, 2, 1, true)
			if len(baseline) != 2 || baseline[1].result.SymbolID != "exact" {
				t.Fatalf("expected exact at the boundary before reranking: %+v", baseline)
			}
			d, err := rerankSearchCandidates(t.Context(), pool, q, snapshot, nil, tc.diagnostics)
			if err != nil || d.Fallback != "" {
				t.Fatalf("rank: %v %+v", err, d)
			}
			got := selectSearchCandidates(pool, q, 2, 1, true)
			applyDeferredGraphRank(got, q)
			if len(got) != 2 || got[1].result.SymbolID != "exact" || got[1].score != baseline[1].score {
				t.Fatalf("exact lost at top-k boundary: %+v", got)
			}
			// With room for both, graph order still promotes the center,
			// preserving the exact and sparse slots and their original scores.
			sparse := searchCandidate{score: 9.85, result: SearchResult{SymbolID: "sparse"}}
			selected := []searchCandidate{pool[0], pool[1], sparse, pool[2]}
			applyDeferredGraphRank(selected, q)
			for i, id := range []string{"center", "exact", "sparse", "initial"} {
				if selected[i].result.SymbolID != id || selected[i].score != []float64{10, 9.9, 9.85, 9.8}[i] ||
					(selected[i].result.Ranking != nil) != (tc.diagnostics && id != "sparse") {
					t.Fatalf("unexpected result at slot %d: %+v", i, selected[i])
				}
			}
		})
	}
}

func TestGraphRankWorktreeParity(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "one.go", "package app\nfunc Caller() int { /* flux vortex */ return Callee() }\n")
	write(t, repo, "two.go", "package app\nfunc Callee() int { /* flux vortex */ return 42 }\n")
	ancestorTestCommit(t, repo, "initial")
	opts := SearchOptions{Worktree: true, Profile: ProfileFull, CacheDir: t.TempDir(), IndexAllFiles: true, Ranking: "graph", RankingComponents: true}
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull}, opts.CacheDir); err != nil {
		t.Fatal(err)
	}
	query := func(options SearchOptions) SearchResponse {
		t.Helper()
		response, err := SearchRepository(t.Context(), repo, "test", "flux vortex", options)
		if err != nil {
			t.Fatal(err)
		}
		return response
	}
	for _, edited := range []bool{false, true} {
		if edited {
			write(t, repo, "one.go", "package app\nfunc Caller() int { /* flux vortex */ return 1 }\n")
		}
		got := query(opts)
		if !edited && !got.Stats.IndexCacheHit {
			t.Fatal("unchanged worktree missed committed cache")
		}
		if edited && (got.Stats.Overlay == nil || got.Stats.Overlay.FilesReparsed != 1) {
			t.Fatalf("expected one edited file, got %+v", got.Stats.Overlay)
		}
		cold := opts
		cold.DisableCache = true
		want := query(cold)
		if len(got.Results) < 2 || got.Stats.Ranking == nil || !reflect.DeepEqual(got.Stats.Ranking, want.Stats.Ranking) || !reflect.DeepEqual(got.Results, want.Results) {
			t.Fatalf("edited=%t: cached ranking %+v and results %+v differ from cold ranking %+v and results %+v", edited, got.Stats.Ranking, got.Results, want.Stats.Ranking, want.Results)
		}
	}
	opts.Ranking, opts.RankingComponents = "", false
	data, err := json.Marshal(query(opts).Stats)
	if err != nil || !bytes.HasPrefix(data, []byte(`{"worktree_overlay":`)) || bytes.Contains(data, []byte(`"ranking":`)) {
		t.Fatalf("default worktree stats: %s (%v)", data, err)
	}
}

// A recursive self-call carries no ranking signal: it adds no transition,
// so the recursive symbol keeps no mass of its own.
func TestGraphRankIgnoresRecursiveCalls(t *testing.T) {
	index := map[string]int{"a": 0, "b": 1}
	edges := []RelationRecord{{Type: "CALLS", FromID: "a", ToID: "b", Confidence: .75}}
	want, _, err := graphRankTransitions(t.Context(), index, edges)
	if err != nil {
		t.Fatal(err)
	}
	for _, kind := range []string{"CALLS", "CONSTRUCTS", "ASYNC_CALLS"} {
		edges = append(edges, RelationRecord{Type: kind, FromID: "b", ToID: "b", Confidence: .92,
			Evidence: []Evidence{{Kind: RecursiveEvidence}}})
	}
	got, _, err := graphRankTransitions(t.Context(), index, edges)
	if err != nil || !slices.Equal(got, want) {
		t.Fatalf("got %v, want %v (err %v)", got, want, err)
	}
	if !RecursiveCall(edges[1]) || !recursiveMark(edges[1]) || RecursiveCall(edges[0]) || recursiveMark(RelationRecord{Type: "CALLS", FromID: "a", ToID: "a"}) || RecursiveCall(RelationRecord{Type: "IMPORTS", FromID: "a", ToID: "a"}) {
		t.Fatal("RecursiveCall: wrong verdict")
	}
}

// A self-call ahead of a real edge must not consume the last slot or
// trigger fallback. A non-call self-relation still counts toward the cap.
func TestGraphRankRecursiveRelationBudget(t *testing.T) {
	ctx := t.Context()
	snapshot := ProviderSnapshot{Relations: []RelationRecord{
		{Type: "CALLS", FromID: "a", ToID: "a", Confidence: .92, Evidence: []Evidence{{Kind: RecursiveEvidence}}},
		{Type: "ASYNC_CALLS", FromID: "a", ToID: "a", Confidence: .92},
		{Type: "CONSTRUCTS", FromID: "a", ToID: "a", Confidence: .92},
		{Type: "IMPORTS", FromID: "a", ToID: "a", Confidence: 1},
		{Type: "CALLS", FromID: "a", ToID: "b", Confidence: 1},
	}}
	cache := newCachedSearchSnapshot("test", "commit", "tree", ProviderSnapshotOptions{}, snapshot, ctx)
	path := filepath.Join(t.TempDir(), "store.sqlite")
	if err := buildSearchStore(ctx, path, "digest", nil, &cache); err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite", "file:"+sqliteURLPath(path)+"?mode=ro&immutable=1")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	lazy := &lazySearchGraph{ctx: ctx, store: &searchSelectionStore{db: db}, pool: newSnapshotStrings(nil)}
	if rows := lazy.incident(map[string]bool{"a": true}); lazy.err != nil || len(rows) != len(snapshot.Relations) {
		t.Fatalf("unbounded read returned %d rows: %v", len(rows), lazy.err)
	}
	for name, graph := range map[string]*lazySearchGraph{"memory": nil, "store": lazy} {
		t.Run(name, func(t *testing.T) {
			for _, limit := range []int{1, 2} {
				pool := []searchCandidate{
					{score: 2, result: SearchResult{SymbolID: "a"}},
					{score: 1, result: SearchResult{SymbolID: "b"}},
				}
				d, err := rerankWithRelationLimit(ctx, pool, buildSearchQuery("flux"), snapshot, graph, true, limit)
				if err != nil || d.InputRelations != 2 ||
					(limit == 1 && d.Fallback != "input_relation_bound") ||
					(limit == 2 && (d.Fallback != "" || d.Transitions != 2)) {
					t.Errorf("limit %d: %+v, err %v, store error %v", limit, d, err, lazy.err)
				}
			}
		})
	}
}
