package sem

import (
	"encoding/json"
	"flag"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"
)

// updateStreams rewrites only the stream expectations under streamsDir, so a
// change regenerates the expectations of the fixtures it touches and nothing
// else:
//
//	go test ./internal/sem -update-streams
//
// -update rewrites them too, together with every other golden file.
var updateStreams = flag.Bool("update-streams", false, "regenerate the stream expectations under testdata/streams")

// streamsDir holds one expectation per worker-order test and profile:
// streamsDir/<test name>/<profile>.ndjson, where the test name is the full
// subtest path.
const streamsDir = "testdata/streams"

// streamHeaderDropped lists the header fields that describe the provider
// build or the temporary checkout rather than the fixture. Every fixture
// carries the same value, so keeping one would make a revision bump, a schema
// feature or a grammar pin rewrite every expectation.
var streamHeaderDropped = []string{
	"capabilities",
	"commit",
	"identity_revision",
	"language_versions",
	"provider",
	"provider_version",
	"relation_set",
	"repo_key",
	"repo_root",
	"schema_features",
	"schema_version",
	"tree",
}

// streamExpectationHeader re-encodes a stream header without the fields in
// streamHeaderDropped. The remaining fields keep their encoded values; keys
// come out sorted.
func streamExpectationHeader(t *testing.T, header string) string {
	t.Helper()
	var fields map[string]json.RawMessage
	if err := json.Unmarshal([]byte(header), &fields); err != nil {
		t.Fatalf("stream header: %v\n%s", err, header)
	}
	for _, key := range streamHeaderDropped {
		delete(fields, key)
	}
	data, err := json.Marshal(fields)
	if err != nil {
		t.Fatal(err)
	}
	return string(data)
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

// streamRecordDiff lists the lines only the expectation has (-) and the lines
// only the stream has (+), each as a multiset and in sorted order.
func streamRecordDiff(want, got string) string {
	count := map[string]int{}
	for line := range strings.Lines(want) {
		count[strings.TrimSuffix(line, "\n")]--
	}
	for line := range strings.Lines(got) {
		count[strings.TrimSuffix(line, "\n")]++
	}
	var missing, extra []string
	for line, n := range count {
		for ; n < 0; n++ {
			missing = append(missing, "- "+line)
		}
		for ; n > 0; n-- {
			extra = append(extra, "+ "+line)
		}
	}
	slices.Sort(missing)
	slices.Sort(extra)
	const shown = 40
	var b strings.Builder
	fmt.Fprintf(&b, "%d expected records missing, %d unexpected records\n", len(missing), len(extra))
	for _, lines := range [][]string{missing, extra} {
		for i, line := range lines {
			if i == shown {
				fmt.Fprintf(&b, "  ... %d more\n", len(lines)-shown)
				break
			}
			b.WriteString(line + "\n")
		}
	}
	return b.String()
}

// Every expectation must belong to a test that still exists and to a
// profile, so a renamed or deleted test cannot leave a stale file behind
// that nothing checks.
func TestStreamExpectationsHaveTests(t *testing.T) {
	tests := map[string]bool{}
	files, err := filepath.Glob("*_test.go")
	if err != nil {
		t.Fatal(err)
	}
	fset := token.NewFileSet()
	for _, file := range files {
		parsed, err := parser.ParseFile(fset, file, nil, parser.SkipObjectResolution)
		if err != nil {
			t.Fatal(err)
		}
		for _, decl := range parsed.Decls {
			if fn, ok := decl.(*ast.FuncDecl); ok && fn.Recv == nil {
				tests[fn.Name.Name] = true
			}
		}
	}
	profiles := map[string]bool{}
	for _, p := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		profiles[string(p)+".ndjson"] = true
	}
	count := 0
	err = filepath.WalkDir(streamsDir, func(path string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		count++
		rel, err := filepath.Rel(streamsDir, path)
		if err != nil {
			return err
		}
		parts := strings.Split(filepath.ToSlash(rel), "/")
		if len(parts) < 2 || !strings.HasPrefix(parts[0], "Test") || !tests[parts[0]] {
			t.Errorf("%s belongs to no test in this package", filepath.ToSlash(path))
		}
		if !profiles[parts[len(parts)-1]] {
			t.Errorf("%s is not named after a profile", filepath.ToSlash(path))
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	if count == 0 {
		t.Fatalf("no stream expectations under %s", streamsDir)
	}
}

// A revision bump, a provider or schema version, a grammar pin or another
// emission order must leave an expectation unchanged; a changed record must
// not, and the report must name it.
func TestStreamExpectationIgnoresProviderHeader(t *testing.T) {
	stream := func(revision, version string, records ...string) string {
		header := `{"schema_version":"` + version + `","provider":"entire-graph","provider_version":"` + version +
			`","identity_revision":"` + revision + `","repo_root":"<repo>","repo_key":"local/fixture","commit":"<git-id>","tree":"<git-id>",` +
			`"languages":["Go"],"capabilities":["ndjson"],"schema_features":["x-` + version + `"],"language_versions":{"go":"` + version +
			`"},"profile":"fast","relation_set":["CALLS"],"stats":{"files":1}}`
		return header + "\n" + strings.Join(records, "\n") + "\n"
	}
	const file = `{"record_type":"file","path":"a.go"}`
	const symbol = `{"record_type":"symbol","id":"local/fixture:Go:a.go:function:A"}`
	want := streamExpectation(t, stream("1", "1.0", symbol, file))
	if got := streamExpectation(t, stream("2", "2.0", file, symbol)); got != want {
		t.Fatalf("provider header or order changed the expectation:\n%s\n%s", want, got)
	}
	if want != `{"languages":["Go"],"profile":"fast","stats":{"files":1}}`+"\n"+file+"\n"+symbol+"\n" {
		t.Fatalf("expectation:\n%s", want)
	}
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
