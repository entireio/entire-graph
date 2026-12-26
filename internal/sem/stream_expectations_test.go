package sem

import (
	"encoding/json"
	"flag"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"testing"
)

// updateStreams rewrites the stream expectations of the tests that run: the
// files under streamsDir and the representative streams in
// representativeStreams. It rewrites no other golden file:
//
//	go test ./internal/sem -update-streams
//
// A full run with it also deletes every stream expectation no test wrote.
// -update rewrites the stream expectations too, together with every other
// golden file.
var updateStreams = flag.Bool("update-streams", false, "regenerate the stream expectations under testdata/streams and testdata/rust-*.ndjson.golden")

// streamsDir holds one expectation per worker-order test and profile:
// streamsDir/<test name>/<profile>.ndjson, where the test name is the full
// subtest path.
const streamsDir = "testdata/streams"

// representativeStreams maps the tests that keep their full-profile stream
// in record order to that file.
var representativeStreams = map[string]string{
	"TestRustProviderWorkerOrder/full/head":  "testdata/rust-provider.ndjson.golden",
	"TestRustMixedLanguageWorkerOrder/full":  "testdata/rust-mixed.ndjson.golden",
	"TestVueCorpusWorkerOrder/helpdesk/full": "testdata/rust-vue-helpdesk.ndjson.golden",
}

// streamHeaderDropped lists the header fields that describe the provider
// build or the temporary checkout rather than the fixture. Every fixture
// carries the same value, so keeping one would make a revision bump, a schema
// feature or a grammar pin rewrite every expectation.
var streamHeaderDropped = []string{
	"capabilities",
	"identity_revision",
	"language_versions",
	"provider",
	"provider_version",
	"relation_set",
	"repo_key",
	"repo_root",
	"schema_features",
	"schema_version",
}

// streamHeaderGitIDs lists the header fields that hold a Git object ID. Its
// value depends on the temporary checkout, but whether there is one tells a
// committed-tree stream from a working-tree stream, so an expectation keeps
// the field with a non-empty value replaced by gitIDPlaceholder.
var streamHeaderGitIDs = []string{"commit", "tree"}

const gitIDPlaceholder = `"<git-id>"`

// streamExpectationHeader re-encodes a stream header without the fields in
// streamHeaderDropped and with the Git object IDs replaced. The remaining
// fields keep their encoded values; keys come out sorted.
func streamExpectationHeader(t *testing.T, header string) string {
	t.Helper()
	var fields map[string]json.RawMessage
	if err := json.Unmarshal([]byte(header), &fields); err != nil {
		t.Fatalf("stream header: %v\n%s", err, header)
	}
	for _, key := range streamHeaderDropped {
		delete(fields, key)
	}
	for _, key := range streamHeaderGitIDs {
		if value, ok := fields[key]; ok && string(value) != `""` && string(value) != "null" {
			fields[key] = json.RawMessage(gitIDPlaceholder)
		}
	}
	// Keep <git-id> as written, like the records do.
	var data strings.Builder
	encoder := json.NewEncoder(&data)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(fields); err != nil {
		t.Fatal(err)
	}
	return strings.TrimSuffix(data.String(), "\n")
}

// streamExpectation renders a normalized stream as its expectation: the
// filtered header, then every record sorted, one per line.
func streamExpectation(t *testing.T, stream string) string {
	t.Helper()
	header, rest, _ := strings.Cut(stream, "\n")
	records := strings.Split(strings.TrimSuffix(rest, "\n"), "\n")
	records = slices.DeleteFunc(records, func(line string) bool { return line == "" })
	slices.Sort(records)
	return streamExpectationHeader(t, header) + "\n" + strings.Join(append(records, ""), "\n")
}

// streamExpectationPath names the expectation of the running test.
func streamExpectationPath(t *testing.T, profile string) string {
	t.Helper()
	if profile == "" {
		t.Fatal("stream header has no profile")
	}
	return filepath.Join(append([]string{streamsDir}, append(strings.Split(t.Name(), "/"), profile+".ndjson")...)...)
}

// streamRunPattern selects exactly the running test for go test -run.
func streamRunPattern(name string) string {
	parts := strings.Split(name, "/")
	for i, part := range parts {
		parts[i] = "^" + regexp.QuoteMeta(part) + "$"
	}
	return strings.Join(parts, "/")
}

// checkStreamExpectation compares a normalized stream with its expectation.
// A mismatch names the fixture and lists the records only one side has.
func checkStreamExpectation(t *testing.T, profile, stream string) {
	t.Helper()
	path := streamExpectationPath(t, profile)
	recordStreamExpectation(path)
	got := streamExpectation(t, stream)
	if *updateGolden || *updateStreams {
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(got), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	data, err := os.ReadFile(path)
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	want := normalizeSnapshotText(string(data))
	if got == want {
		return
	}
	regenerate := fmt.Sprintf("go test ./internal/sem -run '%s' -update-streams", streamRunPattern(t.Name()))
	if err != nil {
		t.Fatalf("fixture %s profile %s has no expectation %s; review the stream below, then record it with:\n\t%s\n\n%s",
			t.Name(), profile, filepath.ToSlash(path), regenerate, got)
	}
	t.Fatalf("fixture %s profile %s differs from %s; review, then record it with:\n\t%s\n\n%s",
		t.Name(), profile, filepath.ToSlash(path), regenerate, streamRecordDiff(want, got))
}

// streamRecordDelta returns the lines only the expectation has and the lines
// only the stream has, each as a multiset and in sorted order.
func streamRecordDelta(want, got string) (missing, extra []string) {
	count := map[string]int{}
	for line := range strings.Lines(want) {
		count[strings.TrimSuffix(line, "\n")]--
	}
	for line := range strings.Lines(got) {
		count[strings.TrimSuffix(line, "\n")]++
	}
	for line, n := range count {
		for ; n < 0; n++ {
			missing = append(missing, line)
		}
		for ; n > 0; n-- {
			extra = append(extra, line)
		}
	}
	slices.Sort(missing)
	slices.Sort(extra)
	return missing, extra
}

// streamRecordDiff lists the lines only the expectation has (-) and the lines
// only the stream has (+), each as a multiset and in sorted order.
func streamRecordDiff(want, got string) string {
	missing, extra := streamRecordDelta(want, got)
	const shown = 40
	var b strings.Builder
	fmt.Fprintf(&b, "%d expected records missing, %d unexpected records\n", len(missing), len(extra))
	for _, side := range []struct {
		mark  string
		lines []string
	}{{"- ", missing}, {"+ ", extra}} {
		for i, line := range side.lines {
			if i == shown {
				fmt.Fprintf(&b, "  ... %d more\n", len(side.lines)-shown)
				break
			}
			b.WriteString(side.mark + line + "\n")
		}
	}
	return b.String()
}

// streamExpectationsSeen holds every stream expectation a test of this run
// read or wrote, as a slash-separated path.
var streamExpectationsSeen = struct {
	sync.Mutex
	paths map[string]bool
}{paths: map[string]bool{}}

func recordStreamExpectation(path string) {
	streamExpectationsSeen.Lock()
	defer streamExpectationsSeen.Unlock()
	streamExpectationsSeen.paths[filepath.ToSlash(path)] = true
}

// streamExpectationFiles lists the stream expectations on disk under root:
// every file under streamsDir and every representative stream that exists.
func streamExpectationFiles(root string) ([]string, error) {
	var files []string
	err := filepath.WalkDir(filepath.Join(root, streamsDir), func(path string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		rel, err := filepath.Rel(root, path)
		files = append(files, filepath.ToSlash(rel))
		return err
	})
	if err != nil && !os.IsNotExist(err) {
		return nil, err
	}
	for _, path := range representativeStreams {
		if _, err := os.Stat(filepath.Join(root, path)); err == nil {
			files = append(files, path)
		} else if !os.IsNotExist(err) {
			return nil, err
		}
	}
	slices.Sort(files)
	return files, nil
}

// unseenStreamExpectations returns the files of streamExpectationFiles that
// are not in seen.
func unseenStreamExpectations(root string, seen map[string]bool) ([]string, error) {
	files, err := streamExpectationFiles(root)
	return slices.DeleteFunc(files, func(path string) bool { return seen[path] }), err
}

// fullTestRun reports whether this run selects every test of the package, so
// every stream expectation a test reads or writes was reached.
func fullTestRun() bool {
	for _, name := range []string{"test.run", "test.skip", "test.list"} {
		if f := flag.Lookup(name); f != nil && f.Value.String() != "" {
			return false
		}
	}
	return true
}

// checkStreamExpectationsSeen runs after the tests. When a full run passed,
// the stream expectations on disk must be exactly those a test read or
// wrote: a missing one already failed its test, and a leftover one, from a
// renamed or deleted test, subtest or profile, fails here by name. A full
// run with -update-streams or -update deletes the leftovers instead.
// It returns the exit code for the run.
func checkStreamExpectationsSeen(code int) int {
	if code != 0 || !fullTestRun() {
		return code
	}
	streamExpectationsSeen.Lock()
	defer streamExpectationsSeen.Unlock()
	leftovers, err := unseenStreamExpectations(".", streamExpectationsSeen.paths)
	if err != nil {
		fmt.Fprintf(os.Stderr, "stream expectations: %v\n", err)
		return 1
	}
	if len(leftovers) == 0 {
		return code
	}
	if *updateGolden || *updateStreams {
		for _, path := range leftovers {
			if err := os.Remove(filepath.FromSlash(path)); err != nil {
				fmt.Fprintf(os.Stderr, "stream expectations: %v\n", err)
				return 1
			}
			fmt.Fprintf(os.Stderr, "deleted %s: no test wrote it\n", path)
			removeEmptyStreamDirs(filepath.Dir(filepath.FromSlash(path)))
		}
		return code
	}
	fmt.Fprintln(os.Stderr, "FAIL: no test of this run read or wrote these stream expectations; delete them or run go test ./internal/sem -update-streams:")
	for _, path := range leftovers {
		fmt.Fprintf(os.Stderr, "\t%s\n", path)
	}
	return 1
}

// removeEmptyStreamDirs removes dir and its parents below streamsDir while
// they are empty.
func removeEmptyStreamDirs(dir string) {
	for dir != streamsDir && strings.HasPrefix(filepath.ToSlash(dir), streamsDir+"/") {
		if os.Remove(dir) != nil {
			return
		}
		dir = filepath.Dir(dir)
	}
}

// The leftover check finds exactly the expectations no test reached: a file
// of a removed subtest, a dropped profile or a stale representative stream,
// and nothing a test read.
func TestUnseenStreamExpectations(t *testing.T) {
	root := t.TempDir()
	for _, path := range []string{
		streamsDir + "/TestA/fast/case/fast.ndjson",
		streamsDir + "/TestA/fast/old-case/fast.ndjson",
		streamsDir + "/TestA/full/case/full.ndjson",
		streamsDir + "/TestB/syntax-only.ndjson",
		representativeStreams["TestRustProviderWorkerOrder/full/head"],
		"testdata/unrelated.golden",
	} {
		writeFile(t, root, path, "{}\n")
	}
	seen := map[string]bool{
		streamsDir + "/TestA/fast/case/fast.ndjson": true,
		streamsDir + "/TestB/syntax-only.ndjson":    true,
	}
	got, err := unseenStreamExpectations(root, seen)
	if err != nil {
		t.Fatal(err)
	}
	want := []string{
		streamsDir + "/TestA/fast/old-case/fast.ndjson",
		streamsDir + "/TestA/full/case/full.ndjson",
		representativeStreams["TestRustProviderWorkerOrder/full/head"],
	}
	slices.Sort(want)
	if !slices.Equal(got, want) {
		t.Fatalf("leftovers:\n got %q\nwant %q", got, want)
	}
	seen[want[0]], seen[want[1]], seen[want[2]] = true, true, true
	if got, err := unseenStreamExpectations(root, seen); err != nil || len(got) != 0 {
		t.Fatalf("leftovers after every file was seen: %q, %v", got, err)
	}
}

// A revision bump, a provider or schema version, a grammar pin, another Git
// object ID or another emission order must leave an expectation unchanged; a
// changed record must not, and the report must name it. Whether the stream
// names a commit and a tree, which tells a committed-tree stream from a
// working-tree stream, must change it too.
func TestStreamExpectationIgnoresProviderHeader(t *testing.T) {
	commit := `"0123456789abcdef0123456789abcdef01234567"`
	stream := func(revision, version string, records ...string) string {
		header := `{"schema_version":"` + version + `","provider":"entire-graph","provider_version":"` + version +
			`","identity_revision":"` + revision + `","repo_root":"<repo>","repo_key":"local/fixture","commit":` + commit + `,"tree":` + commit + `,` +
			`"languages":["Go"],"capabilities":["ndjson"],"schema_features":["x-` + version + `"],"language_versions":{"go":"` + version +
			`"},"profile":"fast","relation_set":["CALLS"],"stats":{"files":1}}`
		return header + "\n" + strings.Join(records, "\n") + "\n"
	}
	const file = `{"record_type":"file","path":"a.go"}`
	const symbol = `{"record_type":"symbol","id":"local/fixture:Go:a.go:function:A"}`
	want := streamExpectation(t, stream("1", "1.0", symbol, file))
	commit = `"<git-id>"`
	if got := streamExpectation(t, stream("2", "2.0", file, symbol)); got != want {
		t.Fatalf("provider header, Git object ID or order changed the expectation:\n%s\n%s", want, got)
	}
	if want != `{"commit":"<git-id>","languages":["Go"],"profile":"fast","stats":{"files":1},"tree":"<git-id>"}`+"\n"+file+"\n"+symbol+"\n" {
		t.Fatalf("expectation:\n%s", want)
	}
	commit = `""`
	worktree := streamExpectation(t, stream("1", "1.0", symbol, file))
	if worktree == want || !strings.HasPrefix(worktree, `{"commit":"","languages"`) {
		t.Fatalf("a stream without a commit has the expectation of one with a commit:\n%s", worktree)
	}
	commit = `"<git-id>"`
	changed := strings.Replace(symbol, `:A"`, `:B"`, 1)
	got := streamExpectation(t, stream("1", "1.0", changed, file))
	if got == want {
		t.Fatal("a changed record left the expectation unchanged")
	}
	diff := streamRecordDiff(want, got)
	if !strings.Contains(diff, "- "+symbol+"\n") || !strings.Contains(diff, "+ "+changed+"\n") || strings.Contains(diff, file) {
		t.Fatalf("diff does not name exactly the changed record:\n%s", diff)
	}
}
