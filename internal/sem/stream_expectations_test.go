package sem

import (
	"encoding/json"
	"flag"
	"fmt"
	"go/ast"
	"go/build"
	"go/parser"
	"go/token"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"unicode"
	"unicode/utf8"
)

// updateStreams rewrites the stream expectations of the tests that run: the
// files under streamsDir and the representative streams in
// representativeStreams. It rewrites no other golden file:
//
//	go test ./internal/sem -update-streams
//
// It also deletes the stream expectations of the top-level tests that ran
// with every subtest and did not write them.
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

// streamExpectationRoot names the top-level test that reads the expectation
// at path: the first directory under streamsDir, or the first element of the
// test name a representative stream belongs to.
func streamExpectationRoot(path string) string {
	for name, representative := range representativeStreams {
		if representative == path {
			root, _, _ := strings.Cut(name, "/")
			return root
		}
	}
	root, _, _ := strings.Cut(strings.TrimPrefix(path, streamsDir+"/"), "/")
	return root
}

// streamTestRoots lists the top-level tests the test files in dir declare:
// all of them, whatever their build constraints, and those built for the
// platform and build tags of this test binary.
func streamTestRoots(dir string) (declared, built map[string]bool, err error) {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil, nil, err
	}
	declared, built = map[string]bool{}, map[string]bool{}
	fset := token.NewFileSet()
	for _, entry := range entries {
		name := entry.Name()
		if entry.IsDir() || !strings.HasSuffix(name, "_test.go") {
			continue
		}
		file, err := parser.ParseFile(fset, filepath.Join(dir, name), nil, parser.SkipObjectResolution)
		if err != nil {
			return nil, nil, err
		}
		match, err := build.Default.MatchFile(dir, name)
		if err != nil {
			return nil, nil, err
		}
		for _, decl := range file.Decls {
			fn, ok := decl.(*ast.FuncDecl)
			if !ok || fn.Recv != nil || !isGoTestFunc(fn.Name.Name) {
				continue
			}
			declared[fn.Name.Name] = true
			if match {
				built[fn.Name.Name] = true
			}
		}
	}
	return declared, built, nil
}

// isGoTestFunc reports whether go test runs a function of this name as a test:
// Test, then nothing or a character that is not a lower-case letter.
func isGoTestFunc(name string) bool {
	rest, ok := strings.CutPrefix(name, "Test")
	if !ok {
		return false
	}
	r, _ := utf8.DecodeRuneInString(rest)
	return rest == "" || !unicode.IsLower(r)
}

// undeclaredStreamExpectations returns the stream expectations under root
// whose top-level test no test file declares, on any platform.
func undeclaredStreamExpectations(root string, declared map[string]bool) ([]string, error) {
	files, err := streamExpectationFiles(root)
	return slices.DeleteFunc(files, func(path string) bool { return declared[streamExpectationRoot(path)] }), err
}

// unseenStreamExpectations returns the stream expectations under root that
// belong to a top-level test in ran and are not in seen.
func unseenStreamExpectations(root string, ran, seen map[string]bool) ([]string, error) {
	files, err := streamExpectationFiles(root)
	return slices.DeleteFunc(files, func(path string) bool { return seen[path] || !ran[streamExpectationRoot(path)] }), err
}

// splitRunPattern splits a -test.run expression into one pattern per test
// level, at each slash outside brackets and parentheses, as go test does.
func splitRunPattern(pattern string) []string {
	var parts []string
	brackets, parens, start := 0, 0, 0
	for i := 0; i < len(pattern); i++ {
		switch pattern[i] {
		case '\\':
			i++
		case '[':
			brackets++
		case ']':
			brackets = max(brackets-1, 0)
		case '(':
			if brackets == 0 {
				parens++
			}
		case ')':
			if brackets == 0 {
				parens = max(parens-1, 0)
			}
		case '/':
			if brackets == 0 && parens == 0 {
				parts = append(parts, pattern[start:i])
				start = i + 1
			}
		}
	}
	return append(parts, pattern[start:])
}

// completeStreamTests returns the top-level tests of this run that ran with
// every subtest, so every stream expectation they read or write was reached:
// the tests built into this binary that -test.run selects. It returns false
// when the run selects tests below the top level, skips tests or only lists
// them, because then no test is known to have run completely.
func completeStreamTests(built map[string]bool) (map[string]bool, bool) {
	for _, name := range []string{"test.skip", "test.list"} {
		if f := flag.Lookup(name); f != nil && f.Value.String() != "" {
			return nil, false
		}
	}
	pattern := ""
	if f := flag.Lookup("test.run"); f != nil {
		pattern = f.Value.String()
	}
	levels := splitRunPattern(pattern)
	if len(levels) != 1 {
		return nil, false
	}
	selects, err := regexp.Compile(levels[0])
	if err != nil {
		return nil, false
	}
	ran := map[string]bool{}
	for name := range built {
		if selects.MatchString(name) {
			ran[name] = true
		}
	}
	return ran, true
}

// checkStreamExpectationsSeen runs after the tests. When they passed, every
// stream expectation of a top-level test that ran completely must have been
// read or written by it: a missing one already failed its test, and a
// leftover one, from a renamed or deleted subtest or profile, fails here by
// name. A test this platform does not build never ran here, so its
// expectations are left to the platforms that build it. A file whose
// top-level test no test file declares fails TestStreamExpectationsHaveTests
// instead. With -update-streams or -update the leftovers are deleted.
// It returns the exit code for the run.
func checkStreamExpectationsSeen(code int) int {
	if code != 0 {
		return code
	}
	_, built, err := streamTestRoots(".")
	if err != nil {
		fmt.Fprintf(os.Stderr, "stream expectations: %v\n", err)
		return 1
	}
	ran, ok := completeStreamTests(built)
	if !ok {
		return code
	}
	streamExpectationsSeen.Lock()
	defer streamExpectationsSeen.Unlock()
	leftovers, err := unseenStreamExpectations(".", ran, streamExpectationsSeen.paths)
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
	fmt.Fprintln(os.Stderr, "FAIL: the tests that ran did not read or write these stream expectations; delete them or rerun those tests with -update-streams:")
	for _, path := range leftovers {
		fmt.Fprintf(os.Stderr, "\t%s\n", path)
	}
	return 1
}

// Every stream expectation belongs to a top-level test that a test file of
// this package declares, for this platform or another: an expectation of a
// renamed or deleted test fails here on every platform and in every shard
// that runs this test, without a full run.
func TestStreamExpectationsHaveTests(t *testing.T) {
	declared, _, err := streamTestRoots(".")
	if err != nil {
		t.Fatal(err)
	}
	undeclared, err := undeclaredStreamExpectations(".", declared)
	if err != nil {
		t.Fatal(err)
	}
	if len(undeclared) > 0 {
		t.Fatalf("no test file declares the top-level test of these stream expectations; delete them:\n\t%s", strings.Join(undeclared, "\n\t"))
	}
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

// The leftover check finds exactly the expectations of the tests that ran
// that no test reached: a file of a removed subtest, a dropped profile or a
// stale representative stream, and nothing a test read or a test that did
// not run owns.
func TestUnseenStreamExpectations(t *testing.T) {
	root := t.TempDir()
	for _, path := range []string{
		streamsDir + "/TestA/fast/case/fast.ndjson",
		streamsDir + "/TestA/fast/old-case/fast.ndjson",
		streamsDir + "/TestA/full/case/full.ndjson",
		streamsDir + "/TestB/syntax-only.ndjson",
		streamsDir + "/TestElsewhere/fast.ndjson",
		representativeStreams["TestRustProviderWorkerOrder/full/head"],
		"testdata/unrelated.golden",
	} {
		writeFile(t, root, path, "{}\n")
	}
	ran := map[string]bool{"TestA": true, "TestB": true, "TestRustProviderWorkerOrder": true}
	seen := map[string]bool{
		streamsDir + "/TestA/fast/case/fast.ndjson": true,
		streamsDir + "/TestB/syntax-only.ndjson":    true,
	}
	got, err := unseenStreamExpectations(root, ran, seen)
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
	if got, err := unseenStreamExpectations(root, ran, seen); err != nil || len(got) != 0 {
		t.Fatalf("leftovers after every file was seen: %q, %v", got, err)
	}
	ran["TestElsewhere"] = true
	if got, err := unseenStreamExpectations(root, ran, seen); err != nil || !slices.Equal(got, []string{streamsDir + "/TestElsewhere/fast.ndjson"}) {
		t.Fatalf("leftovers once TestElsewhere ran: %q, %v", got, err)
	}
	undeclared, err := undeclaredStreamExpectations(root, map[string]bool{"TestA": true, "TestB": true, "TestElsewhere": true})
	if err != nil || !slices.Equal(undeclared, []string{representativeStreams["TestRustProviderWorkerOrder/full/head"]}) {
		t.Fatalf("undeclared: %q, %v", undeclared, err)
	}
}

// A test declared in a file this platform does not build counts as declared,
// so its expectations are no leftovers anywhere, but not as built, so a run
// here does not expect them to be read.
func TestStreamTestRoots(t *testing.T) {
	other := "windows"
	if runtime.GOOS == other {
		other = "linux"
	}
	dir := t.TempDir()
	writeFile(t, dir, "here_test.go", "package p\n\nimport \"testing\"\n\nfunc TestHere(t *testing.T) {}\nfunc Testable() {}\nfunc helper(t *testing.T) {}\nfunc Test_x(t *testing.T) {}\n")
	writeFile(t, dir, "constrained_test.go", "//go:build "+other+"\n\npackage p\n\nimport \"testing\"\n\nfunc TestConstrained(t *testing.T) {}\n")
	writeFile(t, dir, "suffix_"+other+"_test.go", "package p\n\nimport \"testing\"\n\nfunc TestSuffix(t *testing.T) {}\n")
	writeFile(t, dir, "plain.go", "package p\n\nfunc TestNotATestFile() {}\n")
	declared, built, err := streamTestRoots(dir)
	if err != nil {
		t.Fatal(err)
	}
	keys := func(m map[string]bool) []string { return slices.Sorted(maps.Keys(m)) }
	if got, want := keys(declared), []string{"TestConstrained", "TestHere", "TestSuffix", "Test_x"}; !slices.Equal(got, want) {
		t.Fatalf("declared %q, want %q", got, want)
	}
	if got, want := keys(built), []string{"TestHere", "Test_x"}; !slices.Equal(got, want) {
		t.Fatalf("built %q, want %q", got, want)
	}
}

// A run pattern splits into levels at slashes outside brackets and
// parentheses; only a one-level pattern selects whole top-level tests.
func TestSplitRunPattern(t *testing.T) {
	for pattern, want := range map[string][]string{
		"":                      {""},
		"^(TestA|TestB)$":       {"^(TestA|TestB)$"},
		"^TestA$/^case$":        {"^TestA$", "^case$"},
		"TestA/fast/x":          {"TestA", "fast", "x"},
		"Test(A/B)":             {"Test(A/B)"},
		"Test[/]A":              {"Test[/]A"},
		`Test\/A`:               {`Test\/A`},
		"^Test(Vue|Rust)[A-Z]/": {"^Test(Vue|Rust)[A-Z]", ""},
	} {
		if got := splitRunPattern(pattern); !slices.Equal(got, want) {
			t.Errorf("splitRunPattern(%q) = %q, want %q", pattern, got, want)
		}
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
