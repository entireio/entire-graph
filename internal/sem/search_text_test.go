package sem

import (
	"bytes"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/redact"
)

func TestCommittedSearchInventoryPrecedesFiltering(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{
		".graphignore": "go.mod\n",
		"go.mod":       "module sample\n",
		"sub/leaf.go":  "package sub\nfunc Leaf() {}\n",
	})
	// A manifest excluded from ranking is not proof of a missing file.
	var root committedSearchInventory
	sc, err := prepareSource(t.Context(), repo, ProviderSnapshotOptions{searchInventory: &root})
	if err != nil {
		t.Fatal(err)
	}
	defer sc.close()
	if !root.atRoot || !root.paths["go.mod"] || slices.Contains(sc.paths, "go.mod") {
		t.Fatalf("lost the distinction between listed and admitted paths: %+v, %v", root, sc.paths)
	}
	var nested committedSearchInventory
	sub, err := prepareSource(t.Context(), filepath.Join(repo, "sub"), ProviderSnapshotOptions{searchInventory: &nested})
	if err != nil {
		t.Fatal(err)
	}
	defer sub.close()
	if nested.atRoot || !nested.paths["leaf.go"] {
		t.Fatalf("subdirectory must still consult the parent scope: %+v", nested)
	}
}

// File read counters miss redundant Git inventory walks and empty readers.
// Count those operations on a real selective hit, without a timing assertion.
func TestWarmQueryReusesFilteredInventory(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("POSIX Git observer")
	}
	files := map[string]string{
		"focus.go":  "package p\nfunc FindQuartzSpindle() int { return 7 }\n",
		"caller.go": "package p\nfunc ReadPivot() int { return FindQuartzSpindle() }\n",
	}
	for n := range 12 {
		files[fmt.Sprintf("part%d.go", n)] = fmt.Sprintf("package p\nfunc Part%d() int { return %d }\n", n, n)
	}
	repo, cache := aliasGrepFixture(t, files), t.TempDir()
	if _, _, err := PreindexProviderSnapshot(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull}, cache); err != nil {
		t.Fatal(err)
	}
	realGit, err := exec.LookPath("git")
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	log := filepath.Join(dir, "calls")
	t.Setenv("QUERY_TEST_GIT", realGit)
	t.Setenv("QUERY_TEST_LOG", log)
	const script = `#!/bin/sh
case "$1 $2 $3 $4" in
  "ls-tree -r -z --end-of-options") echo inventory >> "$QUERY_TEST_LOG" ;;
  "cat-file --batch-command "*) echo reader >> "$QUERY_TEST_LOG" ;;
esac
exec "$QUERY_TEST_GIT" "$@"
`
	if err := os.WriteFile(filepath.Join(dir, "git"), []byte(script), 0755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	got, err := SearchRepository(t.Context(), repo, "test", "FindQuartzSpindle", SearchOptions{CacheDir: cache, Profile: ProfileFull, TopK: 1})
	if err != nil {
		t.Fatal(err)
	}
	if !got.Stats.IndexCacheHit || got.Stats.IndexTextReads == 0 || got.Stats.FilesIndexed >= len(files) ||
		len(got.Results) != 1 || got.Results[0].FilePath != "focus.go" {
		t.Fatalf("expected a selective index hit, got %+v", got.Stats)
	}
	calls, err := os.ReadFile(log)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Count(string(calls), "inventory") != 1 || strings.Count(string(calls), "reader") > 1 {
		t.Fatalf("repeated committed source setup: %s", calls)
	}
}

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
