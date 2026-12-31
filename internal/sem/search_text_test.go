package sem

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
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
	view := &checkoutView{byPath: map[string]Checkout{"sub/dep": {}}}
	if root.rulesOut("sub/dep/leaf.go", view) || !root.rulesOut("sub/depot/leaf.go", view) || root.rulesOut("go.mod", view) {
		t.Fatal("only a missing path outside the selected checkout can be ruled out")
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

func TestSearchTextDirectoryBudget(t *testing.T) {
	// Project the directory from one full-sized row rather than compressing
	// 200,000 bodies. The default inventory cap must leave room for filters.
	paths := make([]string, 200_000)
	for i := range paths {
		paths[i] = "src/packages/subdirectory/example.go"
	}
	limit, err := textFilterBudget(paths)
	if err != nil || limit <= 0 || limit >= maxTextFilter {
		t.Fatalf("unexpected filter budget %d: %v", limit, err)
	}
	text := strings.Repeat("interesting text ", 200)
	row := searchTextRow{Path: []byte(paths[0]), End: 1<<63 - 1, Size: defaultMaxParseBytes, Filter: searchTextFilter(text, limit)}
	data, err := json.Marshal(row)
	if err != nil || len(row.Filter) != limit || (len(data)+1)*len(paths)+2 > maxTextDirectory {
		t.Fatalf("row size %d exceeds the directory budget at %d bytes per filter: %v", len(data), limit, err)
	}
	index := &searchTextIndex{rows: map[string]searchTextRow{paths[0]: row}}
	if !index.possible(paths[0], "interesting") {
		t.Fatal("a reduced filter lost a real match")
	}
	long := strings.Repeat("x", 300)
	for i := range paths {
		paths[i] = long
	}
	var dst bytes.Buffer
	writer := &searchTextWriter{dst: &dst}
	writer.add(sourceContext{paths: paths}, providerFileResult{path: long, searchContent: &text})
	if writer.err == nil || writer.zip != nil || dst.Len() != 0 {
		t.Fatal("an oversized path directory must fail before the first body is compressed")
	}
}

func TestCommittedSearchMasksBeforeMatching(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{
		"leaf.go":   "package sample\nfunc MapleTerrace() string {\n password := \"inventedCanaryValue\"\n return password\n}\n",
		"other.go":  "package sample\nconst token = \"inventedCanaryValue readInt SilverBirch\"\n",
		"marked.go": string(utf16WithMark("package sample\nconst password = \"inventedCanaryValue\"\n", binary.LittleEndian)),
		"plain.go":  "package sample\nfunc SilverBirch() {}\n",
	})
	const version = "masked-test"
	opts := SearchOptions{Profile: ProfileFull, TopK: 5, CacheDir: t.TempDir()}
	if _, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, ProviderSnapshotOptions{Profile: opts.Profile}, opts.CacheDir); err != nil || hit {
		t.Fatalf("index hit=%v err=%v", hit, err)
	}
	path := searchTextTestPath(t, opts.CacheDir)
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct{ query, want string }{
		{"CanaryValue", ""}, {"redacted", ""}, {"integer", ""},
		{"MapleTerrace", "leaf.go"}, {"MapleTerrace CanaryValue", "leaf.go"},
		{"SilverBirch", "plain.go"},
	} {
		t.Run(tc.query, func(t *testing.T) {
			search := func(options SearchOptions) SearchResponse {
				t.Helper()
				got, err := SearchRepository(t.Context(), repo, version, tc.query, options)
				if err != nil {
					t.Fatal(err)
				}
				return got
			}
			if err := os.WriteFile(path, raw, 0600); err != nil {
				t.Fatal(err)
			}
			warm := search(opts)
			s := warm.Stats
			if !s.IndexCacheHit || s.PreselectionBackend != "index" || s.FilesContentRead+s.QueryFilesRead+s.UsageFilesRead+s.ContextBlockFilesRead != 0 {
				t.Fatalf("expected a source-free index hit: %+v", s)
			}
			if tc.want != "" {
				if len(warm.Results) != 1 || warm.Results[0].FilePath != tc.want || strings.Contains(warm.Results[0].Snippet, "CanaryValue") {
					t.Fatal("lost visible evidence or retained a masked value")
				}
			} else if len(warm.Results) != 0 {
				t.Fatal("a masked value or display marker became searchable")
			}
			check := func(route string, got SearchResponse) {
				t.Helper()
				wantHit := route == "damaged" || route == "missing"
				if got.Stats.IndexCacheHit != wantHit {
					t.Errorf("%s graph hit = %t, want %t", route, got.Stats.IndexCacheHit, wantHit)
				}
				if !reflect.DeepEqual(got.Results, warm.Results) {
					t.Errorf("%s returned %d results, want the same %d ranked windows as the index", route, len(got.Results), len(warm.Results))
				}
				if route != "uncached" && (got.Stats.PreselectionBackend != "git-tree-grep" || got.Stats.FilesIndexed != s.FilesIndexed) {
					t.Errorf("%s selected %d files via %s, want %d via git-tree-grep", route, got.Stats.FilesIndexed, got.Stats.PreselectionBackend, s.FilesIndexed)
				}
			}
			cold := opts
			cold.CacheDir = t.TempDir()
			check("cold", search(cold))
			cold.DisableCache = true
			check("uncached", search(cold))
			// Damage only the first member (leaf.go), keeping the directory
			// valid. A visible term will require a targeted Git fallback.
			if tc.want == "leaf.go" {
				bad := bytes.Clone(raw)
				bad[0] ^= 1
				if err := os.WriteFile(path, bad, 0600); err != nil {
					t.Fatal(err)
				}
				check("damaged", search(opts))
			}
			removeSearchText(t, opts.CacheDir)
			check("missing", search(opts))
		})
	}
}

func TestWarmQueryFallsBackToSelectedCheckout(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{
		"depot/host.go": "package host\nfunc HostMaple() {}\n",
	})
	child := filepath.Join(repo, "dep")
	git(t, repo, "init", "-q", child)
	write(t, child, "leaf.go", "package leaf\nfunc SelectedOrchid() string {\n password := \"inventedCanaryValue\"\n return password\n}\n")
	git(t, child, "add", ".")
	git(t, child, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "child")
	pin := strings.TrimSpace(gitInput(t, child, "", "rev-parse", "HEAD"))
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+pin+",dep")
	git(t, repo, "commit", "-qm", "pin child")
	write(t, child, "leaf.go", "package leaf\nfunc DifferentOrchid() {}\n")

	ctx, err := WithCheckouts(t.Context(), repo, true, nil)
	if err != nil {
		t.Fatal(err)
	}
	const version = "child-text"
	opts := SearchOptions{CacheDir: t.TempDir(), Profile: ProfileFull}
	if _, hit, err := PreindexProviderSnapshot(ctx, repo, version, ProviderSnapshotOptions{Profile: opts.Profile}, opts.CacheDir); err != nil || hit {
		t.Fatalf("index hit=%v err=%v", hit, err)
	}
	search := func() SearchResponse {
		t.Helper()
		got, err := SearchRepository(ctx, repo, version, "SelectedOrchid", opts)
		if err != nil || !got.Stats.IndexCacheHit {
			t.Fatalf("search hit=%v err=%v", got.Stats.IndexCacheHit, err)
		}
		return got
	}
	want := search()
	if len(want.Results) != 1 || want.Results[0].FilePath != "dep/leaf.go" ||
		!strings.Contains(want.Results[0].Snippet, "SelectedOrchid") || strings.Contains(want.Results[0].Snippet, "CanaryValue") {
		t.Fatalf("expected the masked, committed child result, got %+v", want.Results)
	}
	// Damage just the first member (dep/leaf.go). This exercises the same
	// fallback as an omitted large body without a multi-megabyte fixture.
	path := searchTextTestPath(t, opts.CacheDir)
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	raw[0] ^= 1
	if err := os.WriteFile(path, raw, 0600); err != nil {
		t.Fatal(err)
	}
	if got := search(); got.Stats.QueryFilesRead == 0 || !reflect.DeepEqual(got.Results, want.Results) {
		t.Fatalf("expected the same results via child fallback, reads=%d results=%+v", got.Stats.QueryFilesRead, got.Results)
	}
}

func TestSearchTextFallbackAndScope(t *testing.T) {
	repo := aliasGrepFixture(t, map[string]string{
		".graphignore": "skip.go\n",
		"skip.go":      "package sample\nfunc ExcludedAlbatross() {}\n",
		"found.go":     "package sample\nfunc VisibleAlbatross() {}\n",
		"private.go":   "package sample\nconst password = \"synthetic-placeholder-only\"\n",
		"binary.dat":   "data\x00password = \"synthetic-placeholder-only\"\n",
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
	if row, ok := idx.rows["binary.dat"]; !ok || row.Size != -1 || len(row.Filter) != 0 || !idx.possible("binary.dat", "placeholder") {
		t.Error("binary data must have neither a searchable member nor a filter")
	}
	// Both the member and its filter must be derived from the safe text.
	// Otherwise the filter can retain information about the withheld value.
	const safe = "package sample\nconst password = \"**********\"\n"
	if body, ok := idx.read("private.go"); !ok || body != safe || !bytes.Equal(idx.rows["private.go"].Filter, searchTextFilter(safe, maxTextFilter)) {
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

// Compare the complete gzip stream, filters, offsets and footer as well as
// the lookup decision. A silently disabled shortcut would pass equality alone.
func TestSearchTextMemberReuse(t *testing.T) {
	root := t.TempDir()
	entry := func(letter string) cacheEntry {
		e, err := newCacheEntry(root, "search", searchSnapshotCacheVersion(), strings.Repeat(letter, 64))
		if err != nil {
			t.Fatal(err)
		}
		return e
	}
	first, second := entry("a"), entry("b")
	opts := ProviderSnapshotOptions{extraction: &indexExtraction{entry: cacheEntry{relative: "variant"}, routedProfile: ProfileFull}}
	const secret = "inventedCanaryValue"
	const plain = "package x\r\nconst password = \"" + secret + "\"\r\n"
	paths := []string{"a.go", "x\xff.txt", "binary", "lib.ts", "empty"}
	files := []string{plain, string(utf16WithMark(plain, binary.LittleEndian)), "x\x00y", strings.Repeat("export const live = 2;\n", 128), ""}
	sc := sourceContext{paths: paths}
	build := func(target cacheEntry, reuse *searchTextReuse, expectHits bool) []byte {
		t.Helper()
		var dst bytes.Buffer
		w := &searchTextWriter{dst: &dst, reuse: reuse}
		for i, path := range paths {
			p := w.prepare(path, files[i])
			unchanged := i != 2 && (i != 0 || files[0] == plain)
			if (p.member != nil) != (expectHits && unchanged) {
				t.Fatalf("hit %q = %v", path, p.member != nil)
			}
			// Exercise the ordered fallback for an exhausted speculative window.
			if i%2 != 0 {
				p = nil
			}
			w.add(sc, providerFileResult{path: path, searchContent: &files[i], prepared: p})
		}
		if err := w.finish(target); err != nil {
			t.Fatal(err)
		}
		if reuse != nil {
			reuse.close()
			if err := os.WriteFile(filepath.Join(root, searchTextEntry(target).relative), dst.Bytes(), 0600); err != nil {
				t.Fatal(err)
			}
			reuse.publish(w.filterBytes)
		}
		return dst.Bytes()
	}
	firstBase := newSearchTextReuse(opts, first, "version")
	if firstBase == nil {
		t.Fatal("missing routed text base")
	}
	firstBytes := build(first, firstBase, false)
	basePath := filepath.Join(root, firstBase.base.relative)
	proofs, err := os.ReadFile(basePath)
	if err != nil || bytes.Contains(proofs, []byte(secret)) {
		t.Fatalf("unexpected reuse metadata: %v", err)
	}
	open := func() *searchTextReuse { return newSearchTextReuse(opts, second, "version") }
	reuse := open()
	defer reuse.close()
	w := &searchTextWriter{reuse: reuse}
	for _, in := range [][2]string{
		{"b.go", plain}, {"a.go", strings.ReplaceAll(plain, "\r\n", "\n")}, {"a.go", strings.ReplaceAll(plain, "Canary", "CanaRy")}, {"a.go", files[1]}, {"x\xff.txt", plain}, {"binary", files[2]},
	} {
		if w.prepare(in[0], in[1]).member != nil {
			t.Fatalf("reused changed or binary input for %q", in[0])
		}
	}
	// Move every following member and change the first directory row.
	files[0] += "// extra source bytes before every copied member\n"
	want := build(second, nil, false)
	if got := build(second, reuse, true); !bytes.Equal(got, want) {
		t.Fatal("copied members differ from fresh sidecar")
	}
	idx := openSearchText(second)
	if idx == nil {
		t.Fatal("new directory failed integrity check")
	}
	for _, path := range paths[:2] {
		content, ok := idx.read(path)
		if !ok || strings.Contains(content, secret) {
			t.Fatalf("unmasked or missing output for %q", path)
		}
	}
	idx.file.Close()
	if err := os.WriteFile(basePath, proofs, 0600); err != nil {
		t.Fatal(err)
	}
	t.Run("filter budget", func(t *testing.T) {
		r := open()
		defer r.close()
		w := &searchTextWriter{reuse: r, dst: &bytes.Buffer{}, filterBytes: 24}
		p := w.prepare(paths[3], files[3])
		if p.member == nil {
			t.Fatal("missing control hit")
		}
		row, _, _ := w.writeMember(sc, providerFileResult{path: paths[3], searchContent: &files[3], prepared: p})
		if !bytes.Equal(row.Filter, searchTextFilter(files[3], 24)) {
			t.Fatal("reused incompatible filter")
		}
	})
	t.Run("incompatible", func(t *testing.T) {
		for _, change := range []func(*ProviderSnapshotOptions){
			func(o *ProviderSnapshotOptions) { o.extraction.entry.relative = "other-policy" },
			func(o *ProviderSnapshotOptions) { o.ForceRebuild = true },
			func(o *ProviderSnapshotOptions) { o.extraction.retry = true },
			func(o *ProviderSnapshotOptions) { o.extraction.routedProfile = ProfileFast },
			func(o *ProviderSnapshotOptions) { o.extraction.routedProfile = "" },
			func(o *ProviderSnapshotOptions) { o.indexSpool = &indexSpool{growth: func() int64 { return 128 }} },
		} {
			o := opts
			o.extraction = &indexExtraction{entry: opts.extraction.entry, routedProfile: ProfileFull}
			change(&o)
			r := newSearchTextReuse(o, second, "version")
			if r != nil && r.file != nil {
				r.close()
				t.Fatal("read incompatible prior text")
			}
		}
		if r := newSearchTextReuse(opts, second, "changed"); r.file != nil {
			r.close()
			t.Fatal("read another provider version")
		}
	})
	filePath := filepath.Join(root, searchTextEntry(first).relative)
	for _, tc := range []struct {
		name, path string
		source     []byte
		offset     int
	}{
		{"marker", basePath, proofs, 0}, {"directory", filePath, firstBytes, len(firstBytes) - 37}, {"member", filePath, firstBytes, 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			bad := bytes.Clone(tc.source)
			bad[tc.offset] ^= 1
			if err := os.WriteFile(tc.path, bad, 0600); err != nil {
				t.Fatal(err)
			}
			r := open()
			w := &searchTextWriter{reuse: r}
			p := w.prepare(paths[0], plain)
			if p.member != nil || strings.Contains(p.raw, secret) || p.raw == "" {
				t.Fatal("damaged bytes did not trigger fresh masking")
			}
			if tc.name == "member" && w.prepare(paths[3], files[3]).member == nil {
				t.Fatal("damage disabled an unrelated intact member")
			}
			r.close()
			if err := os.WriteFile(tc.path, tc.source, 0600); err != nil {
				t.Fatal(err)
			}
		})
	}
	t.Run("symbolic link", func(t *testing.T) {
		if runtime.GOOS == "windows" {
			return
		} // link privileges vary
		outside := filepath.Join(t.TempDir(), "lexical")
		if err := os.WriteFile(outside, firstBytes, 0600); err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(filePath); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(outside, filePath); err != nil {
			t.Fatal(err)
		}
		if r := open(); r.file != nil {
			r.close()
			t.Fatal("accepted redirected member file")
		}
	})
}
