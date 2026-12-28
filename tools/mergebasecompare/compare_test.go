package main

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// fakeBuild answers snapshots from a function of the fixture's files, so the
// comparison is tested without building the graph twice.
type fakeBuild struct {
	revision string
	edit     func(fixture string, profile string, rels []string) []string
	dropFile bool // leave out the file record
}

func (f fakeBuild) snapshot(_ context.Context, dir, profile string, _ bool, _ int) ([]byte, string, error) {
	name, err := os.ReadFile(filepath.Join(dir, "NAME"))
	if err != nil {
		return nil, "", err
	}
	fixture := strings.TrimSpace(string(name))
	rels := []string{
		rel("DEFINES", "file:m.py", "Python:m.py:function:a"),
		rel("DEFINES", "file:m.py", "Python:m.py:function:b"),
		rel("CALLS", "Python:m.py:function:a", "Python:m.py:function:b"),
	}
	if f.edit != nil {
		rels = f.edit(fixture, profile, rels)
	}
	out := stream(f.revision, profile, rels)
	if f.dropFile {
		out = strings.Replace(out, `{"record_type":"file","id":"local/fixture:file:m.py","path":"m.py","language":"Python"}`+"\n", "", 1)
	}
	return []byte(out), "", nil
}

func rel(typ, from, to string) string {
	return fmt.Sprintf(`{"record_type":"relation","from_id":"local/fixture:%s","to_id":"local/fixture:%s","type":%q,"confidence":0.92,"resolution":"exact"}`, from, to, typ)
}

func stream(revision, profile string, rels []string) string {
	lines := []string{
		fmt.Sprintf(`{"schema_version":"1.6","identity_revision":%q,"repo_key":"local/fixture","profile":%q}`, revision, profile),
		`{"record_type":"file","id":"local/fixture:file:m.py","path":"m.py","language":"Python"}`,
		`{"record_type":"symbol","id":"local/fixture:Python:m.py:function:a","name":"a","language":"Python"}`,
		`{"record_type":"symbol","id":"local/fixture:Python:m.py:function:b","name":"b","language":"Python"}`,
	}
	lines = append(lines, rels...)
	lines = append(lines, fmt.Sprintf(`{"record_type":"summary","stats":{"relations":%d}}`, len(rels)))
	return strings.Join(lines, "\n") + "\n"
}

func fixtures(names ...string) []fixture {
	var out []fixture
	for _, n := range names {
		out = append(out, fixture{Name: n, Files: []corpus.File{
			{Path: "NAME", Data: []byte(n + "\n")},
			{Path: "m.py", Data: []byte("def a():\n    return b()\n\ndef b():\n    return 2\n")},
		}})
	}
	return out
}

func compare(t *testing.T, base, head fakeBuild, intended string, names ...string) (int, string) {
	t.Helper()
	fx := fixtures(names...)
	res, err := collect(context.Background(), collectOptions{
		Base: base, Head: head, BaseLabel: "b0", HeadLabel: "h1",
		Fixtures: fx, Total: len(fx), Shard: 0, Shards: 1, Jobs: 2, Work: t.TempDir(),
	})
	if err != nil {
		t.Fatal(err)
	}
	m, err := mergeShards([]shardResult{res})
	if err != nil {
		t.Fatal(err)
	}
	entries, err := parseEntries([]byte(intended))
	if err != nil {
		t.Fatal(err)
	}
	o := judge(m.Changes, changeEntries(nil, entries))
	var b strings.Builder
	render(&b, m, o)
	code := 0
	if len(o.Blocking) > 0 {
		code = 1
	}
	return code, b.String()
}

// dropCall is a head that loses the one CALLS edge of one fixture in the
// profiles that resolve calls.
func dropCall(fixture string) func(string, string, []string) []string {
	return func(f, profile string, rels []string) []string {
		if f != fixture || profile == "syntax-only" {
			return rels
		}
		return rels[:2]
	}
}

func TestDroppedEdgeFailsAndNamesFixtureAndEdge(t *testing.T) {
	code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "60", edit: dropCall("corpus/case-0002")},
		"", "corpus/case-0001", "corpus/case-0002", "cases/other")
	if code != 1 {
		t.Fatalf("exit %d, want 1:\n%s", code, summary)
	}
	want := "corpus/case-0002 fast,full relation CALLS Python:m.py:function:a -> Python:m.py:function:b\n"
	if !strings.Contains(summary, "**Failed.**") || !strings.Contains(summary, want) {
		t.Fatalf("summary does not name the fixture and the edge %q:\n%s", want, summary)
	}
	if !strings.Contains(summary, "| Python | CALLS | 0 | 2 | 0 |") {
		t.Fatalf("summary does not group the removal by language and relation type:\n%s", summary)
	}
	if strings.Contains(summary, "case-0001 ") {
		t.Fatalf("summary names an unchanged fixture:\n%s", summary)
	}
}

func TestListedRemovalPassesAndShowsReason(t *testing.T) {
	intended := "corpus/case-0002 fast,full relation CALLS Python:m.py:function:a -> Python:m.py:function:b # the call goes through a dynamic table\n"
	code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "60", edit: dropCall("corpus/case-0002")},
		intended, "corpus/case-0001", "corpus/case-0002")
	if code != 0 {
		t.Fatalf("exit %d, want 0:\n%s", code, summary)
	}
	if !strings.Contains(summary, "**Passed.**") || !strings.Contains(summary, "### Removed as intended") ||
		!strings.Contains(summary, ": the call goes through a dynamic table") {
		t.Fatalf("summary does not show the intended removal and its reason:\n%s", summary)
	}

	// An entry for one profile does not cover the other.
	partial := strings.Replace(intended, "fast,full", "full", 1)
	if code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "60", edit: dropCall("corpus/case-0002")},
		partial, "corpus/case-0002"); code != 1 || !strings.Contains(summary, "corpus/case-0002 fast relation CALLS") {
		t.Fatalf("an entry for full covered the fast removal (exit %d):\n%s", code, summary)
	}
	// * covers every profile.
	all := strings.Replace(intended, "fast,full", "*", 1)
	if code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "60", edit: dropCall("corpus/case-0002")},
		all, "corpus/case-0002"); code != 0 {
		t.Fatalf("* did not cover every profile (exit %d):\n%s", code, summary)
	}
}

func TestAddOnlyChangePasses(t *testing.T) {
	add := func(f, profile string, rels []string) []string {
		return append(rels, rel("DATA_FLOWS", "Python:m.py:function:b", "Python:m.py:function:a"))
	}
	code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "60", edit: add}, "", "corpus/case-0001")
	if code != 0 {
		t.Fatalf("exit %d, want 0:\n%s", code, summary)
	}
	if !strings.Contains(summary, "| Python | DATA_FLOWS | 3 | 0 | 0 |") || !strings.Contains(summary, "Added records (3)") {
		t.Fatalf("summary does not list the added edges:\n%s", summary)
	}
}

// A bump of the identity revision changes only the stream header, which is
// not compared.
func TestIdentityRevisionAloneIsNoDifference(t *testing.T) {
	code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "61+python.3"}, "", "corpus/case-0001")
	if code != 0 || !strings.Contains(summary, "No record differs.") {
		t.Fatalf("a revision bump alone was reported (exit %d):\n%s", code, summary)
	}
	// Nor does a revision carried on a record.
	base, err := parseRecords([]byte(`{"repo_key":"local/fixture"}` + "\n" + `{"record_type":"symbol","id":"local/fixture:x","identity_revision":"60"}` + "\n"))
	if err != nil {
		t.Fatal(err)
	}
	head, err := parseRecords([]byte(`{"repo_key":"local/fixture"}` + "\n" + `{"record_type":"symbol","id":"local/fixture:x","identity_revision":"61"}` + "\n"))
	if err != nil {
		t.Fatal(err)
	}
	if d := diffRecords("f", "full", base, head); len(d) != 0 {
		t.Fatalf("record identity revision compared: %+v", d)
	}
}

func TestChangedRecordNamesFields(t *testing.T) {
	lower := func(f, profile string, rels []string) []string {
		rels[2] = strings.Replace(rels[2], `"confidence":0.92`, `"confidence":0.5`, 1)
		return rels
	}
	code, summary := compare(t, fakeBuild{revision: "60"}, fakeBuild{revision: "60", edit: lower}, "", "corpus/case-0001")
	if code != 0 {
		t.Fatalf("a changed record blocked (exit %d):\n%s", code, summary)
	}
	if !strings.Contains(summary, "corpus/case-0001 full relation CALLS Python:m.py:function:a -> Python:m.py:function:b [confidence]") {
		t.Fatalf("summary does not name the changed field:\n%s", summary)
	}
}

// A fixture the head build refuses loses every record: that blocks.
func TestRefusalAtHeadBlocks(t *testing.T) {
	base := fakeBuild{revision: "60"}
	head := refusing{fakeBuild{revision: "60"}}
	code, summary := compare(t, base, fakeBuild{revision: "60"}, "", "corpus/case-0001")
	if code != 0 {
		t.Fatalf("control: exit %d\n%s", code, summary)
	}
	fx := fixtures("corpus/case-0001")
	res, err := collect(context.Background(), collectOptions{Base: base, Head: head, Fixtures: fx, Total: 1, Shards: 1, Jobs: 1, Work: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	if o := judge(res.Changes, nil); len(o.Blocking) != 5 {
		t.Fatalf("blocking %d, want 2 symbols + 3 relations: %+v", len(o.Blocking), o.Blocking)
	}
}

type refusing struct{ fakeBuild }

func (r refusing) snapshot(context.Context, string, string, bool, int) ([]byte, string, error) {
	return nil, "exit 1: refused", nil
}

func TestEntriesOnTheMergeBaseAcceptNothing(t *testing.T) {
	line := "corpus/case-0002 * relation CALLS a -> b # reason\n"
	base, err := parseEntries([]byte(line))
	if err != nil {
		t.Fatal(err)
	}
	head, err := parseEntries([]byte(line + "corpus/case-0003 full symbol x # another\n"))
	if err != nil {
		t.Fatal(err)
	}
	got := changeEntries(base, head)
	if len(got) != 1 || got[0].Fixture != "corpus/case-0003" {
		t.Fatalf("change entries %+v, want only the line the change adds", got)
	}
}

func TestParseEntries(t *testing.T) {
	good := `# comment

cases/x full,fast relation CALLS "Go:a b.go:function:f" -> Go:b.go:function:g # spaces are quoted
corpus/case-0001 * symbol Python:m.py:function:a # gone # with a hash
`
	es, err := parseEntries([]byte(good))
	if err != nil {
		t.Fatal(err)
	}
	if len(es) != 2 || es[0].Record != `relation CALLS "Go:a b.go:function:f" -> Go:b.go:function:g` ||
		es[0].Reason != "spaces are quoted" || es[1].Reason != "gone # with a hash" || es[1].Profiles != nil {
		t.Fatalf("parsed %+v", es)
	}
	for _, bad := range []string{
		"corpus/case-0001 full symbol a\n",                  // no reason
		"corpus/case-0001 full symbol a #\n",                // empty reason
		"corpus/case-0001 nightly symbol a # r\n",           // unknown profile
		"corpus/case-0001 full relation CALLS a b # r\n",    // no arrow
		"corpus/case-0001 full widget a # r\n",              // unknown kind
		"corpus/case-0001 full symbol \"unterminated # r\n", // bad quoting
	} {
		if _, err := parseEntries([]byte(bad)); err == nil {
			t.Errorf("accepted %q", bad)
		}
	}
	// A printed record parses back to itself.
	id := `C++:a.h:method:K::f(int, char)`
	line := "cases/x full symbol " + quoteToken(id) + " # r"
	es, err = parseEntries([]byte(line))
	if err != nil || es[0].Record != "symbol "+quoteToken(id) {
		t.Fatalf("round trip of %q: %+v %v", id, es, err)
	}
}

func TestMergeShardsRequiresEveryShard(t *testing.T) {
	shard := func(i, n, fixtures int) shardResult {
		return shardResult{Version: resultVersion, Shard: i, Shards: n, Total: 10, Fixtures: fixtures, Base: "b", Head: "h"}
	}
	if _, err := mergeShards([]shardResult{shard(0, 2, 5), shard(1, 2, 5)}); err != nil {
		t.Fatal(err)
	}
	for name, rs := range map[string][]shardResult{
		"missing":   {shard(0, 2, 5)},
		"twice":     {shard(0, 2, 5), shard(0, 2, 5)},
		"short":     {shard(0, 2, 5), shard(1, 2, 4)},
		"other run": {shard(0, 2, 5), {Version: resultVersion, Shard: 1, Shards: 2, Total: 10, Fixtures: 5, Base: "x", Head: "h"}},
	} {
		if _, err := mergeShards(rs); err == nil {
			t.Errorf("%s: merged", name)
		}
	}
}

func TestCorpusUnionKeepsDeletedFixtures(t *testing.T) {
	a := []corpus.File{{Path: "a.py", Data: []byte("a\n")}}
	b := []corpus.File{{Path: "a.py", Data: []byte("b\n")}}
	all := corpusUnion(map[string][]corpus.File{"x": a, "gone": a}, map[string][]corpus.File{"x": b, "new": b})
	if len(all) != 3 || all[0].Name != "gone" || all[2].Name != "x" || string(all[2].Files[0].Data) != "b\n" {
		t.Fatalf("union %+v", all)
	}
	var seen []string
	for i := 0; i < 2; i++ {
		for _, f := range shardOf(all, i, 2) {
			seen = append(seen, f.Name)
		}
	}
	if len(seen) != 3 {
		t.Fatalf("shards cover %v", seen)
	}
}

// The checked-in files of intended removals parse.
func TestIntendedFileParses(t *testing.T) {
	if _, err := readEntries("intended-removals"); err != nil {
		t.Fatal(err)
	}
}

// A directory of lists reads every *.txt file in name order, each entry
// knowing its file, and a malformed line is reported with its file.
func TestIntendedDirectoryReadsEveryList(t *testing.T) {
	dir := t.TempDir()
	write := func(name, data string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(dir, name), []byte(data), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("20-b.txt", "corpus/case-0002 * symbol Python:m.py:function:b # gone\n")
	write("10-a.txt", "# a comment\ncorpus/case-0001 full symbol Python:m.py:function:a # gone\n")
	write("README.md", "not a list\n")
	entries, err := readEntries(dir)
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, e := range entries {
		got = append(got, fmt.Sprintf("%s:%d %s", e.File, e.Line, e.Fixture))
	}
	if want := []string{"10-a.txt:2 corpus/case-0001", "20-b.txt:1 corpus/case-0002"}; !slices.Equal(got, want) {
		t.Errorf("entries %v, want %v", got, want)
	}
	write("30-c.txt", "corpus/case-0003 full symbol x\n")
	if _, err := readEntries(dir); err == nil || !strings.Contains(err.Error(), "30-c.txt: line 1: no reason") {
		t.Errorf("a list without a reason read with error %v, want one naming 30-c.txt", err)
	}
}

// Where one key holds several records, the records that differ are paired:
// the merge base's unpaired ones are removed and the head's unpaired ones
// added, whichever side has more.
func TestMultiRecordKeyReportsBothSurpluses(t *testing.T) {
	recs := func(confidences ...string) []record {
		var out []record
		for _, c := range confidences {
			out = append(out, record{Kind: "relation", Key: "CALLS a -> b", Language: "Go", Type: "CALLS",
				Value: `{"confidence":` + c + `}`})
		}
		return out
	}
	count := func(cs []change) map[string]int {
		got := map[string]int{}
		for _, c := range cs {
			n := c.Count
			if n == 0 {
				n = 1
			}
			got[c.Change] += n
		}
		return got
	}
	// Head grows: one pair changed, two added.
	if got := count(diffRecords("f", "full", recs("1", "2"), recs("1", "3", "4", "5"))); got["changed"] != 1 || got["added"] != 2 || got["removed"] != 0 {
		t.Fatalf("head surplus: %v", got)
	}
	// Merge base had more: one pair changed, two removed.
	if got := count(diffRecords("f", "full", recs("1", "3", "4", "5"), recs("1", "2"))); got["changed"] != 1 || got["removed"] != 2 || got["added"] != 0 {
		t.Fatalf("merge-base surplus: %v", got)
	}
	// Two pairs changed are counted as two.
	if got := count(diffRecords("f", "full", recs("1", "2"), recs("3", "4"))); got["changed"] != 2 || len(got) != 1 {
		t.Fatalf("two pairs: %v", got)
	}
}

// Partial failures, warnings and language tiers of the summary are compared
// and reported; they never block.
func TestSummaryDiagnosticsAreReported(t *testing.T) {
	const header = `{"repo_key":"local/fixture","partial_failures":[],"warnings":[]}` + "\n"
	const file = `{"record_type":"file","id":"local/fixture:file:bad.js","path":"bad.js","language":"JavaScript"}` + "\n"
	base, err := parseRecords([]byte(header + file +
		`{"record_type":"summary","language_tiers":{"JavaScript":"semantic"},"warnings":[],"partial_failures":[]}` + "\n"))
	if err != nil {
		t.Fatal(err)
	}
	head, err := parseRecords([]byte(header + file +
		`{"record_type":"summary","language_tiers":{"JavaScript":"inventory-only"},"warnings":[{"code":"W_X"}],` +
		`"partial_failures":[{"code":"E_PARSE_ERROR","file_path":"bad.js","identity_revision":"61"}]}` + "\n"))
	if err != nil {
		t.Fatal(err)
	}
	cs := diffRecords("cases/x", "full", base, head)
	var got []string
	for _, c := range cs {
		got = append(got, c.Change+" "+c.Language+" "+c.Record)
	}
	want := []string{
		"changed JavaScript language_tier JavaScript",
		"added JavaScript partial_failure E_PARSE_ERROR bad.js",
		"added - warning W_X",
	}
	if strings.Join(got, "\n") != strings.Join(want, "\n") {
		t.Fatalf("changes:\n%s\nwant:\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
	// The other way round, the removals do not block.
	if o := judge(diffRecords("cases/x", "full", head, base), nil); len(o.Blocking) != 0 || len(o.Other) != 2 {
		t.Fatalf("diagnostic removals: blocking %v, other %v", o.Blocking, o.Other)
	}
	// Without a summary, the header's diagnostics are compared.
	recs, err := parseRecords([]byte(`{"repo_key":"local/fixture","warnings":[{"code":"W_Y"}]}` + "\n"))
	if err != nil || len(recs) != 1 || recs[0].Kind+" "+recs[0].Key != "warning W_Y" {
		t.Fatalf("header diagnostics: %+v %v", recs, err)
	}
}

// A removal is listed once: one an entry accepts is not listed again among
// the other removals.
func TestAcceptedRemovalIsListedOnce(t *testing.T) {
	base := fakeBuild{revision: "60"}
	head := fakeBuild{revision: "60", dropFile: true}
	intended := "corpus/case-0001 * file m.py # the file is no longer indexed\n"
	code, summary := compare(t, base, head, intended, "corpus/case-0001")
	if code != 0 || !strings.Contains(summary, "### Removed as intended") {
		t.Fatalf("exit %d:\n%s", code, summary)
	}
	if strings.Contains(summary, "Other removed records") {
		t.Fatalf("an accepted removal is listed twice:\n%s", summary)
	}
	code, summary = compare(t, base, head, "", "corpus/case-0001")
	if code != 0 || !strings.Contains(summary, "Other removed records (files, externals, diagnostics, refused builds) (3)") {
		t.Fatalf("an unlisted file removal is not listed once per profile (exit %d):\n%s", code, summary)
	}
}

// TestProgressCallsAreSerialised runs many workers with a callback that keeps
// unguarded state, as the collect command's rate limiter does. Under the race
// detector, a call made outside collect's lock fails the test; without it, the
// counts must still arrive one at a time and in order.
func TestProgressCallsAreSerialised(t *testing.T) {
	var names []string
	for i := 0; i < 32; i++ {
		names = append(names, fmt.Sprintf("corpus/case-%04d", i))
	}
	fx := fixtures(names...)
	var seen []int
	total := 0
	_, err := collect(context.Background(), collectOptions{
		Base: fakeBuild{revision: "1"}, Head: fakeBuild{revision: "1"},
		Fixtures: fx, Total: len(fx), Shards: 1, Jobs: 8, Work: t.TempDir(),
		Progress: func(done, n int) {
			seen = append(seen, done)
			total = n
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	if total != len(fx) || len(seen) != len(fx) {
		t.Fatalf("progress called %d times with total %d, want %d", len(seen), total, len(fx))
	}
	for i, d := range seen {
		if d != i+1 {
			t.Fatalf("progress counts %v, want 1..%d in order", seen, len(fx))
		}
	}
}

type countingBuild struct {
	calls  atomic.Int64
	result string
}

func (b *countingBuild) snapshot(_ context.Context, _, profile string, _ bool, _ int) ([]byte, string, error) {
	b.calls.Add(1)
	switch b.result {
	case "refusal":
		return nil, "refusal", nil
	case "failure":
		return nil, "", context.Canceled
	case "invalid":
		return []byte("invalid"), "", nil
	case "E_PARSE_TIMEOUT", "E_ANALYSIS_BUDGET_EXCEEDED":
		return []byte(fmt.Sprintf("{}\n"+`{"record_type":"summary","partial_failures":[{"code":%q}]}`+"\n", b.result)), "", nil
	case "truncated":
		return []byte("{}\n"), "", nil
	}
	return []byte(stream("base", profile, nil)), "", nil
}

func TestBaselineSnapshotReuse(t *testing.T) {
	if runtime.GOOS != "darwin" && runtime.GOOS != "linux" {
		t.Skip("local cache requires flock")
	}
	ctx := context.Background()
	source := &countingBuild{}
	cache := &baselineCache{dir: t.TempDir()}
	f := fixtures("one")[0]
	key, err := fixtureKey(ctx, f, "", true)
	if err != nil {
		t.Fatal(err)
	}
	b := cachedBaseline{source, cache, key}
	request := func(profile string) {
		t.Helper()
		data, refusal, err := b.snapshot(ctx, "", profile, true, 0)
		if err != nil || refusal != "" || string(data) != stream("base", profile, nil) {
			t.Errorf("%s: %s, %q, %v", profile, data, refusal, err)
		}
	}
	for _, profile := range profiles {
		var wg sync.WaitGroup
		for range 2 {
			wg.Go(func() { request(profile) })
		}
		wg.Wait()
		request(profile)
	}
	if source.calls.Load() != 3 || cache.hits.Load() != 6 {
		t.Fatalf("cold + concurrent + warm: %d calls, %d hits", source.calls.Load(), cache.hits.Load())
	}
	entries, err := os.ReadDir(cache.dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range entries {
		if !strings.HasSuffix(e.Name(), ".lock") {
			if err := os.WriteFile(filepath.Join(cache.dir, e.Name()), []byte(strings.Repeat("x", 128)), 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
	for _, profile := range profiles {
		request(profile)
	}
	f.Files[0].Data = []byte("changed")
	b.fixture, err = fixtureKey(ctx, f, "", true)
	if err != nil {
		t.Fatal(err)
	}
	request("fast")
	if source.calls.Load() != 7 {
		t.Fatalf("after corruption and fixture edit: %d calls", source.calls.Load())
	}
	t.Logf("%d producer calls, %d hits including all profiles", source.calls.Load(), cache.hits.Load())
}

func TestBaselineSnapshotFailureRecovery(t *testing.T) {
	if runtime.GOOS != "darwin" && runtime.GOOS != "linux" {
		t.Skip("local cache requires flock")
	}
	ctx := context.Background()
	source := &countingBuild{}
	b := cachedBaseline{source, &baselineCache{dir: t.TempDir()}, "fixture"}
	for _, result := range []string{"refusal", "failure", "invalid", "truncated", "", ""} {
		source.result = result
		data, refusal, err := b.snapshot(ctx, "", "fast", true, 0)
		switch result {
		case "refusal":
			if refusal != result {
				t.Fatal("lost refusal")
			}
		case "failure", "invalid":
			if err == nil {
				t.Fatalf("lost %s", result)
			}
		case "":
			if err != nil || string(data) != stream("base", "fast", nil) {
				t.Fatalf("retry: %s %v", data, err)
			}
		}
	}
	if source.calls.Load() != 5 {
		t.Fatalf("got %d invocations, want 5", source.calls.Load())
	}
}

func TestBaselineSnapshotIncompleteSummary(t *testing.T) {
	if runtime.GOOS != "darwin" && runtime.GOOS != "linux" {
		t.Skip("local cache requires flock")
	}
	for _, code := range []string{"E_PARSE_TIMEOUT", "E_ANALYSIS_BUDGET_EXCEEDED"} {
		t.Run(code, func(t *testing.T) {
			source := &countingBuild{result: code}
			b := cachedBaseline{source, &baselineCache{dir: t.TempDir()}, "fixture"}
			read := func() string {
				t.Helper()
				data, refusal, err := b.snapshot(context.Background(), "", "fast", true, 0)
				if err != nil || refusal != "" {
					t.Fatalf("snapshot: %v %s", err, refusal)
				}
				return string(data)
			}
			if !strings.Contains(read(), code) {
				t.Fatal("lost diagnostic from incomplete run")
			}
			source.result = ""
			if read() != stream("base", "fast", nil) {
				t.Fatal("cached an incomplete baseline")
			}
			if read() != stream("base", "fast", nil) || source.calls.Load() != 2 {
				t.Fatal("did not reuse the recovered baseline")
			}
		})
	}
}

func TestOnlyBaselineReused(t *testing.T) {
	if runtime.GOOS != "darwin" && runtime.GOOS != "linux" {
		t.Skip("local cache requires flock")
	}
	base, head := &countingBuild{}, &countingBuild{}
	opt := collectOptions{
		Base: base, Head: head, BaseCache: &baselineCache{dir: t.TempDir()},
		Fixtures: fixtures("only"), Total: 1, Shards: 1, Jobs: 1,
	}
	for i := range 3 {
		opt.Work = t.TempDir()
		if i == 2 {
			opt.Fixtures[0].Files[1].Data = []byte("def changed(): pass\n")
		}
		res, err := collect(context.Background(), opt)
		if err != nil || len(res.Changes) != 0 {
			t.Fatalf("run %d: %v %+v", i, err, res.Changes)
		}
	}
	if base.calls.Load() != 6 || head.calls.Load() != 9 || opt.BaseCache.hits.Load() != 3 {
		t.Fatalf("base=%d head=%d hits=%d", base.calls.Load(), head.calls.Load(), opt.BaseCache.hits.Load())
	}
	t.Log("original, warm and edited fixture: 6 baseline calls, 9 candidate calls")
}
