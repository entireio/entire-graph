package sem

import (
	"bytes"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/redact"
)

// removeSearchText leaves the complete graph in place. Tests for the Git
// fallback must exercise that route even when a current index built both.
func removeSearchText(t *testing.T, dir string) {
	t.Helper()
	path := searchTextTestPath(t, dir)
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
}

func searchTextTestPath(t *testing.T, dir string) string {
	t.Helper()
	files, err := filepath.Glob(filepath.Join(dir, "search", searchSnapshotCacheVersion(), "*.text"))
	if err != nil || len(files) != 1 {
		t.Fatalf("want one lexical index in %s, got %v, err %v", dir, files, err)
	}
	return files[0]
}

// A source read counter alone misses reads performed by Git's tree grep.
// Make the source objects themselves unavailable after indexing. This tests
// preselection, ranking and literal expansion on both complete graph readers.
func TestWarmQueryUsesIndexWithoutSourceBlobs(t *testing.T) {
	files := map[string]string{
		"focus.go":      "package p\n\n// A quartz spindle.\nfunc FindQuartzSpindle() int { return 7 }\n",
		"caller.go":     "package p\n\nfunc ReadPivot() int { return FindQuartzSpindle() }\n",
		"other.go":      "package p\n\nfunc OtherQuartz() int { return 11 }\n",
		"spare.go":      "package p\n\nfunc Unrelated() int { return 1 }\n",
		"notes.unknown": "Copperwind and CaféMistral are comment-only search targets.\n",
		// Neither file is returned by the one-result query. The first has
		// no ASCII filter and the second passes the filter but loses on rank.
		"unicode.go": "package p\n// Forêt\nconst password = \"synthetic-placeholder-only\"\nfunc FernGrove() {}\n",
		"runner.go":  "package p\n// See FindQuartzSpindle.\nconst token = \"synthetic-placeholder-only\"\nfunc RiverBend() {}\n",
	}
	repo := aliasGrepFixture(t, files)
	dir := t.TempDir()
	const version = "text-test"
	opts := SearchOptions{CacheDir: dir, Profile: ProfileFull, TopK: 1}
	if _, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, ProviderSnapshotOptions{Profile: opts.Profile}, dir); err != nil || hit {
		t.Fatalf("index hit=%v err=%v", hit, err)
	}
	search := func(query string) SearchResponse {
		t.Helper()
		got, err := SearchRepository(t.Context(), repo, version, query, opts)
		if err != nil || !got.Stats.IndexCacheHit || (asciiString(query) && got.Stats.PreselectionBackend != "index") {
			t.Fatalf("%q did not use the complete lexical index: %+v err=%v", query, got.Stats, err)
		}
		s := got.Stats
		if s.FilesContentRead+s.QueryFilesRead+s.UsageFilesRead+s.ContextBlockFilesRead != 0 {
			t.Fatalf("%q read source on an index hit: %+v", query, s)
		}
		return got
	}
	want := map[string]SearchResponse{}
	for _, term := range []string{"FindQuartzSpindle", "quartz", "Copperwind", "CaféMistral", "FernGrove", "RiverBend", "absentmonorail", "redacted"} {
		got := search(term)
		if (len(got.Results) == 0) != (term == "absentmonorail" || term == "redacted") {
			t.Fatalf("unexpected results for %q: %+v", term, got.Results)
		}
		want[term] = got
	}
	if r := want["FindQuartzSpindle"].Results; len(r) != 1 || r[0].FilePath != "focus.go" {
		t.Fatal("expected only the definition to win the one-result query")
	}
	for _, name := range []string{"unicode.go", "runner.go"} {
		if _, changed := redact.SourceIn(name, files[name]); !changed {
			t.Fatalf("%s no longer triggers redaction", name)
		}
	}
	if want["quartz"].Stats.FilesIndexed <= opts.TopK || want["FindQuartzSpindle"].Stats.UsagePreselectionBackend != "index" {
		t.Fatal("fixture no longer ranks more files than it returns")
	}
	for path := range files {
		oid := strings.TrimSpace(gitInput(t, repo, "", "rev-parse", "HEAD:"+path))
		blob := filepath.Join(repo, ".git", "objects", oid[:2], oid[2:])
		if err := os.Rename(blob, blob+".unavailable"); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := gitutil.GrepTreePaths(t.Context(), repo, "HEAD", []string{"quartz"}); err == nil {
		t.Fatal("control tree scan still found the removed objects")
	}
	for _, store := range []string{"1", "0"} {
		t.Setenv(searchStoreEnv, store)
		for term, baseline := range want {
			if got := search(term); strippedSearchJSON(t, got) != strippedSearchJSON(t, baseline) {
				t.Fatalf("store=%s query=%q changed after removing source blobs: got %+v want %+v", store, term, got.Results, baseline.Results)
			}
		}
	}
}

func TestSearchTextFallbackAndScope(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{
		".graphignore": "skip.go\n",
		"skip.go":      "package sample\nfunc ExcludedAlbatross() {}\n",
		"found.go":     "package sample\nfunc VisibleAlbatross() {}\n",
		"private.go":   "package sample\nconst password = \"synthetic-placeholder-only\"\n",
	})
	cache := t.TempDir()
	const version = "text-test"
	opts := SearchOptions{CacheDir: cache, Profile: ProfileFast}
	base, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, ProviderSnapshotOptions{Profile: opts.Profile}, cache)
	if err != nil || hit {
		t.Fatalf("index hit=%v err=%v", hit, err)
	}
	binding, ok, err := loadCachedCompleteSearchSnapshotBinding(t.Context(), repo, version, ProviderSnapshotOptions{Profile: opts.Profile}, cache)
	if err != nil || !ok {
		t.Fatalf("load index=%v err=%v", ok, err)
	}
	idx := openSearchText(binding.entry)
	if idx == nil {
		t.Fatal("missing text index")
	}
	if _, ok := idx.rows["skip.go"]; ok {
		t.Error("ignored file in text index")
	}
	// Both the member and its filter must be derived from the safe text.
	// Otherwise the filter can retain information about the withheld value.
	const safe = "package sample\nconst password = \"**********\"\n"
	if body, ok := idx.read("private.go"); !ok || body != safe || !bytes.Equal(idx.rows["private.go"].Filter, searchTextFilter(safe)) {
		t.Error("expected only the redacted search text and its filter")
	}
	if _, ok := idx.read("found.go"); !ok {
		t.Error("missing ordinary source")
	}
	// A valid directory from a different variant cannot authorize a
	// negative answer here, even if the file was copied intact.
	info, err := idx.file.Stat()
	if err != nil {
		t.Fatal(err)
	}
	other := binding.entry
	other.relative += ".different"
	if idx.load(other, info) {
		t.Error("accepted the directory under a different key")
	}
	idx.file.Close()
	path := searchTextTestPath(t, cache)
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	search := func() SearchResponse {
		t.Helper()
		got, err := SearchRepository(t.Context(), repo, version, "albatross", opts)
		if err != nil || !got.Stats.IndexCacheHit || len(got.Results) != 1 || got.Results[0].FilePath != "found.go" || got.Tree != base.Header.Tree {
			t.Fatalf("wrong result: %+v, err=%v", got.Results, err)
		}
		return got
	}
	want := search()
	for _, pos := range []int{int(idx.rows["found.go"].start), len(raw) - 5} {
		bad := bytes.Clone(raw)
		bad[pos] ^= 1
		if err := os.WriteFile(path, bad, 0600); err != nil {
			t.Fatal(err)
		}
		if got := search(); got.Stats.PreselectionBackend != "git-tree-grep" || !reflect.DeepEqual(got.Results, want.Results) {
			t.Fatalf("corrupt index at %d did not fall back to the original results: %+v", pos, got.Stats)
		}
	}
	removeSearchText(t, cache)
	if got := search(); got.Stats.PreselectionBackend != "git-tree-grep" || !reflect.DeepEqual(got.Results, want.Results) {
		t.Fatalf("did not fall back after losing the index: %+v", got.Stats)
	}
}
