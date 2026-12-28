package main

import (
	"bytes"
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// TestRealBuildAgainstItself runs the real collection path (the probe, the
// fixture load from two source trees, the plain and committed replay paths,
// `entire-graph snapshot` and parseRecords on its output) with a host built
// from this tree and the companion ENTIRE_GRAPH_RUST_BINARY names, on a
// three-fixture corpus. The same build on both sides must give no
// difference. A change to the snapshot stream's header, ids or summary, or
// to how a fixture is written, committed or refused, that the parser does
// not follow shows up here, not only in the CI job.
func TestRealBuildAgainstItself(t *testing.T) {
	core := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if core == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to the absolute path of the standalone-graph companion (mise run build:rust builds it)")
	}
	if runtime.GOOS == "windows" {
		t.Skip("the comparison refuses to run on Windows (errWindows); CI runs it on Linux")
	}
	work := t.TempDir()
	if insideRepository(work) {
		t.Skip("the temporary directory lies inside a Git repository, where the comparison refuses to write fixtures")
	}
	graph := filepath.Join(work, "entire-graph")
	compile := exec.Command("go", "build", "-o", graph, "./cmd/entire-graph")
	compile.Dir = filepath.Join("..", "..")
	if out, err := compile.CombinedOutput(); err != nil {
		t.Fatalf("go build ./cmd/entire-graph: %v\n%s", err, out)
	}

	py := []byte("def a():\n    return b()\n\ndef b():\n    return 2\n")
	plain := []corpus.File{{Path: "m.py", Data: py}}
	// .gitignore sends this fixture through a committed repository.
	committed := []corpus.File{
		{Path: ".gitignore", Data: []byte("ignored.py\n")},
		{Path: "ignored.py", Data: py},
		{Path: "m.py", Data: py},
	}
	writeCorpus := func(root string, fixtures map[string][]corpus.File) string {
		dir := filepath.Join(root, "internal", "corpus", "testdata", "corpus")
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		for name, files := range fixtures {
			data, err := corpus.Format(files)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, name+".fixture"), data, 0o644); err != nil {
				t.Fatal(err)
			}
		}
		return root
	}
	// case-0003 exists only at the merge base: it is replayed from there.
	baseSrc := writeCorpus(filepath.Join(work, "base-src"), map[string][]corpus.File{
		"case-0001": plain, "case-0002": committed, "case-0003": plain,
	})
	headSrc := writeCorpus(filepath.Join(work, "head-src"), map[string][]corpus.File{
		"case-0001": plain, "case-0002": committed,
	})

	jobs := 2
	label := func(s string) *string { return &s }
	c := collectFlags{
		baseGraph: &graph, baseCore: &core, headGraph: &graph, headCore: &core,
		baseSrc: &baseSrc, headSrc: &headSrc, baseLabel: label("b"), headLabel: label("h"),
		jobs: &jobs, work: label(filepath.Join(work, "scratch")),
	}
	res, err := c.collect(context.Background(), 0, 1)
	if err != nil {
		t.Fatal(err)
	}
	if res.Fixtures != 3 || res.Total != 3 {
		t.Fatalf("replayed %d of %d fixtures, want 3 of 3", res.Fixtures, res.Total)
	}
	if len(res.Changes) != 0 {
		t.Fatalf("the same build differs from itself: %+v", res.Changes)
	}
	if res.BaseRecords == 0 || res.BaseRecords != res.HeadRecords {
		t.Fatalf("records: %d at the merge base, %d at the head", res.BaseRecords, res.HeadRecords)
	}

	// The committed path honours the fixture's .gitignore, and the
	// summary's diagnostics are read from the real stream.
	dir := filepath.Join(work, "committed", fixtureName)
	if err := corpus.WriteDir(dir, committed); err != nil {
		t.Fatal(err)
	}
	if err := commitFixture(dir); err != nil {
		t.Fatal(err)
	}
	b := build{Label: "head", Graph: graph, Core: core, Data: filepath.Join(work, "data")}
	// Exercise real streams, including diagnostics, before record normalization.
	cache, err := newBaselineCache(t.TempDir(), b)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	key, err := fixtureKey(ctx, fixture{Name: "committed", Files: committed}, dir, false)
	if err != nil {
		t.Fatal(err)
	}
	cached := cachedBaseline{b, cache, key}
	for _, profile := range profiles {
		raw, refusal, err := b.snapshot(ctx, dir, profile, false, 0)
		if err != nil || refusal != "" {
			t.Fatalf("%s: %v %s", profile, err, refusal)
		}
		for _, state := range []string{"cold", "warm"} {
			data, refusal, err := cached.snapshot(ctx, dir, profile, false, 0)
			if err != nil || refusal != "" || !bytes.Equal(data, raw) {
				t.Fatalf("%s %s differs from uncached output: %v %s", profile, state, err, refusal)
			}
		}
		t.Logf("%s: %d identical bytes uncached, cold and warm", profile, len(raw))
	}
	if cache.hits.Load() != 3 || cache.misses.Load() != 3 {
		t.Fatalf("hits=%d misses=%d", cache.hits.Load(), cache.misses.Load())
	}
	recs, err := snapshotRecords(context.Background(), b, dir, "full", false, 0)
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, r := range recs {
		seen[r.Kind+" "+r.Key] = true
	}
	if !seen["file m.py"] || seen["file ignored.py"] || !seen["language_tier Python"] {
		var keys []string
		for k := range seen {
			keys = append(keys, k)
		}
		t.Fatalf("records of the committed fixture:\n%s", strings.Join(keys, "\n"))
	}
	if !seen["symbol Python:m.py:function:a"] {
		t.Fatalf("no symbol for m.py's a: %v", seen)
	}
}
