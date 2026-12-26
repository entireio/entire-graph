package sem

import (
	"strings"
	"testing"
)

func TestSearchDirectoryScopeBeforeRanking(t *testing.T) {
	t.Parallel()
	repo := gitIDFFixture(t, map[string]string{
		"garden/rows/seed.go":   "package rows\nfunc Sow() string { return \"copperpetal\" }\n",
		"garden/trees/tree.go":  "package trees\nfunc Sprout() string { return \"copperpetal\" }\n",
		"garden-old/archive.go": "package old\nfunc Copperpetal() string { return \"copperpetal\" }\n",
	})
	cache := t.TempDir()
	search := func(t *testing.T, opts SearchOptions) SearchResponse {
		t.Helper()
		opts.Profile, opts.TopK = ProfileFull, 1
		got, err := SearchRepository(t.Context(), repo, "test", "copperpetal", opts)
		if err != nil {
			t.Fatal(err)
		}
		if err := got.Validate(); err != nil {
			t.Fatal(err)
		}
		if len(got.Results) != 1 {
			t.Fatalf("expected one hit, got %+v", got.Results)
		}
		return got
	}
	// The exact name wins the only slot without --in. Even an exhaustive
	// scoped search must leave the complete cache available to other scopes.
	for _, tc := range []struct {
		name string
		opts SearchOptions
	}{
		{"cold", SearchOptions{CacheDir: cache}},
		{"warm", SearchOptions{CacheDir: cache, IndexAllFiles: true}},
		{"working tree", SearchOptions{Worktree: true, DisableCache: true}},
		{"deep", SearchOptions{Worktree: true, Deep: true, IndexAllFiles: true}},
		{"graph", SearchOptions{CacheDir: cache, Ranking: "graph", CalleeHop: true}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			opts := tc.opts
			opts.In = "garden"
			got := search(t, opts)
			if got.Stats.FilesScanned != 2 || !strings.HasPrefix(got.Results[0].FilePath, "garden/") {
				t.Fatalf("wrong search corpus: %d files, top result %q", got.Stats.FilesScanned, got.Results[0].FilePath)
			}
			if tc.name == "warm" && (!got.Stats.IndexCacheHit || got.Stats.PreselectionBackend != "git-tree-grep") {
				t.Fatalf("did not exercise the warm Git path: %+v", got.Stats)
			}
			// The other local file contributes a literal beyond the single
			// ranked slot. A whole-tree Git grep would count the third file.
			cluster := got.LiteralCluster
			if cluster == nil || cluster.HitsTotal != 2 || cluster.FilesTotal != 2 || cluster.Directory != opts.In ||
				!strings.Contains(string(RenderSearchLiteralCluster(cluster)), `under "garden"`) {
				t.Fatalf("wrong scoped literal count or label: %+v", cluster)
			}
			for _, path := range SearchResponsePaths(got) {
				if !strings.HasPrefix(path, "garden/") {
					t.Errorf("out-of-scope answer path %q", path)
				}
			}
		})
	}
	if got := search(t, SearchOptions{CacheDir: cache}); got.Results[0].FilePath != "garden-old/archive.go" {
		t.Fatalf("unscoped search lost the exact name: %+v", got.Results)
	}
}

func TestSearchDirectoryScopeBeforeFileLimit(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "app-old/copperpetal.go", "package old\nfunc Copperpetal() {}\n")
	writeFile(t, repo, "app/unit/entry.go", "package unit\nfunc Seed() string { return \"copperpetal\" }\n")
	writeFile(t, repo, "app/empty.go", "package app\n")
	opts := SearchOptions{Worktree: true, MaxIndexedFiles: 1, In: "app"}
	got, err := SearchRepository(t.Context(), repo, "test", "copperpetal", opts)
	if err != nil {
		t.Fatal(err)
	}
	if got.Stats.FilesIndexed != 1 || len(got.Results) == 0 || got.Results[0].FilePath != "app/unit/entry.go" {
		t.Fatalf("cold file limit excluded the only scoped hit: %+v", got.Results)
	}
}
