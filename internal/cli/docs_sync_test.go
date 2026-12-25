package cli

import (
	"bytes"
	"go/ast"
	"go/parser"
	"go/token"
	"io/fs"
	"math"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// These tests keep three reference documents in step with what they describe:
// the command reference with the help listing, the diagnostic code list with
// the codes the source emits, and the confidence table with the engine output
// the fixture corpus records. Each fails naming the entry to add or remove.

// docsRepoRoot is the repository root seen from this package's directory.
const docsRepoRoot = "../.."

func readRepoDoc(t *testing.T, rel string) string {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(docsRepoRoot, filepath.FromSlash(rel)))
	if err != nil {
		t.Fatal(err)
	}
	return strings.ReplaceAll(string(data), "\r\n", "\n")
}

// markdownTableRows returns the cells of every body row of each Markdown table
// whose first header cell is header. Cells are trimmed; the separator row is
// skipped.
func markdownTableRows(markdown, header string) [][]string {
	var rows [][]string
	inTable := false
	for _, line := range strings.Split(markdown, "\n") {
		line = strings.TrimSpace(line)
		if !strings.HasPrefix(line, "|") {
			inTable = false
			continue
		}
		cells := strings.Split(strings.Trim(line, "|"), "|")
		for i := range cells {
			cells[i] = strings.TrimSpace(cells[i])
		}
		if !inTable {
			inTable = cells[0] == header
			continue
		}
		if strings.Trim(cells[0], "-: ") == "" {
			continue
		}
		rows = append(rows, cells)
	}
	return rows
}

// codeSpanWord is the first word of a cell that opens with a code span:
// "`cache prune`" and "`diff --base A --head B`" give "cache" and "diff".
var codeSpanWord = regexp.MustCompile("^`([A-Za-z0-9_-]+)")

func firstCodeWord(cell string) string {
	match := codeSpanWord.FindStringSubmatch(cell)
	if match == nil {
		return ""
	}
	return match[1]
}

// setDrift returns the names in want but not in got, the names in got but not
// in want, and the names got lists more than once, each sorted.
func setDrift(want, got []string) (missing, extra, repeated []string) {
	wantSet := map[string]bool{}
	for _, name := range want {
		wantSet[name] = true
	}
	gotCount := map[string]int{}
	for _, name := range got {
		gotCount[name]++
	}
	for name := range wantSet {
		if gotCount[name] == 0 {
			missing = append(missing, name)
		}
	}
	for name, count := range gotCount {
		if !wantSet[name] {
			extra = append(extra, name)
		}
		if count > 1 {
			repeated = append(repeated, name)
		}
	}
	slices.Sort(missing)
	slices.Sort(extra)
	slices.Sort(repeated)
	return missing, extra, repeated
}

// helpListedCommands parses the command rows of the root help: two-space
// indent, the name, then at least two spaces before the summary.
var helpCommandRow = regexp.MustCompile(`^  ([a-z][a-z-]*)  +\S`)

func helpListedCommands(help string) []string {
	var names []string
	for _, line := range strings.Split(help, "\n") {
		if match := helpCommandRow.FindStringSubmatch(line); match != nil {
			names = append(names, match[1])
		}
	}
	return names
}

// documentedCommands lists the command of every row in the "Command" tables
// of the command reference.
func documentedCommands(markdown string) []string {
	var names []string
	for _, row := range markdownTableRows(markdown, "Command") {
		if name := firstCodeWord(row[0]); name != "" {
			names = append(names, name)
		}
	}
	return names
}

// TestCommandReferenceMatchesHelp fails when `entire graph help` and
// docs/commands.md list different commands: every public command needs one row
// in a Command table there, and no row may name a command help does not list.
func TestCommandReferenceMatchesHelp(t *testing.T) {
	t.Parallel()
	var help bytes.Buffer
	if err := Run(t.Context(), Options{Stdout: &help}, []string{"help"}); err != nil {
		t.Fatal(err)
	}
	listed := helpListedCommands(help.String())
	// The parse itself must work, or an empty listing would pass vacuously.
	if missing, extra, _ := setDrift(commandNames(), listed); len(missing)+len(extra) > 0 {
		t.Fatalf("help listing parse drifted from the registry: missing %v, extra %v", missing, extra)
	}
	missing, extra, repeated := setDrift(listed, documentedCommands(readRepoDoc(t, "docs/commands.md")))
	for _, name := range missing {
		t.Errorf("help lists %q but docs/commands.md has no row for it", name)
	}
	for _, name := range extra {
		t.Errorf("docs/commands.md has a row for %q, which help does not list", name)
	}
	for _, name := range repeated {
		t.Errorf("docs/commands.md has more than one row for %q", name)
	}
}

func TestCommandReferenceDriftIsReported(t *testing.T) {
	t.Parallel()
	doc := strings.Join([]string{
		"| Code | Meaning |", "| --- | --- |", "| `query` | not a command table |",
		"",
		"| Command | What it does |", "| --- | --- |",
		"| `query` | Finds code. |",
		"| `cache prune` | Prunes. |",
		"| `search` | A hidden alias. |",
		"| `query --head` | Twice. |",
	}, "\n")
	got := documentedCommands(doc)
	if want := []string{"query", "cache", "search", "query"}; !slices.Equal(got, want) {
		t.Fatalf("documentedCommands = %v, want %v", got, want)
	}
	missing, extra, repeated := setDrift([]string{"query", "cache", "def"}, got)
	if !slices.Equal(missing, []string{"def"}) || !slices.Equal(extra, []string{"search"}) || !slices.Equal(repeated, []string{"query"}) {
		t.Fatalf("drift = missing %v, extra %v, repeated %v", missing, extra, repeated)
	}
	// Control: a table that matches reports nothing.
	missing, extra, repeated = setDrift([]string{"query", "cache"}, []string{"cache", "query"})
	if len(missing)+len(extra)+len(repeated) != 0 {
		t.Fatalf("matching sets reported drift: %v %v %v", missing, extra, repeated)
	}
}

// diagnosticCodeLiteral is a warning or partial-failure code. A prefix such as
// "E_REPO_IGNORE_" ends in an underscore and does not match.
var diagnosticCodeLiteral = regexp.MustCompile(`^[EW]_[A-Z0-9]+(_[A-Z0-9]+)*$`)

// rustDiagnosticCodeLiteral finds the same shape quoted in Rust source.
var rustDiagnosticCodeLiteral = regexp.MustCompile(`"([EW]_[A-Z0-9]+(?:_[A-Z0-9]+)*)"`)

// emittedDiagnosticCodes collects every code-shaped string literal in the
// non-test Go source under internal/ and cmd/ and the non-test Rust source of
// rust/graph-core/src, mapped to its first position.
func emittedDiagnosticCodes(t *testing.T) map[string]string {
	t.Helper()
	found := map[string]string{}
	note := func(code, position string) {
		if _, seen := found[code]; !seen {
			found[code] = position
		}
	}
	for _, dir := range []string{"internal", "cmd"} {
		walkSource(t, filepath.Join(docsRepoRoot, dir), ".go", func(path string, _ []byte) {
			if strings.HasSuffix(path, "_test.go") {
				return
			}
			fset := token.NewFileSet()
			file, err := parser.ParseFile(fset, path, nil, parser.SkipObjectResolution)
			if err != nil {
				t.Fatal(err)
			}
			ast.Inspect(file, func(node ast.Node) bool {
				literal, ok := node.(*ast.BasicLit)
				if !ok || literal.Kind != token.STRING {
					return true
				}
				if value, err := strconv.Unquote(literal.Value); err == nil && diagnosticCodeLiteral.MatchString(value) {
					note(value, fset.Position(literal.Pos()).String())
				}
				return true
			})
		})
	}
	walkSource(t, filepath.Join(docsRepoRoot, "rust", "graph-core", "src"), ".rs", func(path string, data []byte) {
		if strings.HasSuffix(path, "_tests.rs") || strings.HasSuffix(path, "_test.rs") {
			return
		}
		for number, line := range rustNonTestLines(string(data)) {
			for _, match := range rustDiagnosticCodeLiteral.FindAllStringSubmatch(line, -1) {
				note(match[1], path+":"+strconv.Itoa(number+1))
			}
		}
	})
	return found
}

func walkSource(t *testing.T, root, suffix string, visit func(path string, data []byte)) {
	t.Helper()
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() {
			if name := entry.Name(); name == "testdata" || name == "tests" {
				return filepath.SkipDir
			}
			return nil
		}
		if !strings.HasSuffix(path, suffix) {
			return nil
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		visit(path, data)
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

// rustNonTestLines returns the file's lines with everything from the first
// `#[cfg(test)]` that opens a module blanked out, keeping line numbers. Test
// modules sit at the end of a Rust file by convention, and their codes are
// fixtures, not codes the engine emits.
func rustNonTestLines(source string) []string {
	lines := strings.Split(source, "\n")
	for i, line := range lines {
		if strings.TrimSpace(line) != "#[cfg(test)]" {
			continue
		}
		for j := i + 1; j < len(lines); j++ {
			next := strings.TrimSpace(lines[j])
			if next == "" || strings.HasPrefix(next, "#[") {
				continue
			}
			if strings.HasPrefix(next, "mod ") || strings.HasPrefix(next, "pub mod ") || strings.HasPrefix(next, "pub(crate) mod ") {
				for k := i; k < len(lines); k++ {
					lines[k] = ""
				}
				return lines
			}
			break
		}
	}
	return lines
}

// documentedDiagnosticCodes maps each code in the "Code" tables of the
// diagnostics reference to its Scope cell.
func documentedDiagnosticCodes(markdown string) (map[string]string, []string) {
	scopes := map[string]string{}
	var listed []string
	for _, row := range markdownTableRows(markdown, "Code") {
		code := firstCodeWord(row[0])
		if code == "" || len(row) < 2 {
			continue
		}
		listed = append(listed, code)
		scopes[code] = strings.Trim(row[1], "`")
	}
	return scopes, listed
}

// TestDiagnosticCodeListMatchesSource fails when a warning or partial-failure
// code appears in the source but not in docs/diagnostics.md, when the list
// names a code no source emits, or when its Scope column disagrees with the
// effect_scope a record naming a file gets.
func TestDiagnosticCodeListMatchesSource(t *testing.T) {
	t.Parallel()
	found := emittedDiagnosticCodes(t)
	// The scan must see codes from the Go host and the Rust engine, or an empty
	// walk would pass vacuously.
	for _, known := range []string{"E_PARSE_ERROR", "W_GO_GRAMMAR_GAP", "W_VALUE_REFERENCES_UNMODELLED", "E_REPO_IGNORE_UNREADABLE"} {
		if _, ok := found[known]; !ok {
			t.Fatalf("source scan missed %s; found %d codes", known, len(found))
		}
	}
	scopes, listed := documentedDiagnosticCodes(readRepoDoc(t, "docs/diagnostics.md"))
	emitted := make([]string, 0, len(found))
	for code := range found {
		emitted = append(emitted, code)
	}
	missing, extra, repeated := setDrift(emitted, listed)
	for _, code := range missing {
		t.Errorf("%s (%s) is not listed in docs/diagnostics.md", code, found[code])
	}
	for _, code := range extra {
		t.Errorf("docs/diagnostics.md lists %s, which no source emits", code)
	}
	for _, code := range repeated {
		t.Errorf("docs/diagnostics.md lists %s more than once", code)
	}
	for code, scope := range scopes {
		if want := sem.DiagnosticEffectScope(code, "named/file"); scope != want {
			t.Errorf("docs/diagnostics.md gives %s the scope %q; effect_scope is %q", code, scope, want)
		}
	}
}

func TestDiagnosticCodeScanSkipsRustTestModules(t *testing.T) {
	t.Parallel()
	source := strings.Join([]string{
		`fn real() { issue("E_PARSE_ERROR", "x"); }`,
		`#[cfg(test)]`,
		`fn helper_only_in_tests() {}`,
		`fn after() { issue("E_KEPT", "y"); }`,
		`#[cfg(test)]`,
		`#[allow(dead_code)]`,
		`mod tests {`,
		`    fn t() { issue("W_FIXTURE_ONLY", "z"); }`,
		`}`,
	}, "\n")
	var got []string
	for _, line := range rustNonTestLines(source) {
		for _, match := range rustDiagnosticCodeLiteral.FindAllStringSubmatch(line, -1) {
			got = append(got, match[1])
		}
	}
	if want := []string{"E_PARSE_ERROR", "E_KEPT"}; !slices.Equal(got, want) {
		t.Fatalf("codes = %v, want %v", got, want)
	}
	scopes, listed := documentedDiagnosticCodes("| Code | Scope | Meaning |\n| --- | --- | --- |\n| `E_PARSE_ERROR` | `file` | x |\n| prose | y | z |")
	if !slices.Equal(listed, []string{"E_PARSE_ERROR"}) || scopes["E_PARSE_ERROR"] != "file" {
		t.Fatalf("documentedDiagnosticCodes = %v %v", listed, scopes)
	}
}

type confidenceRange struct{ low, high float64 }

// corpusConfidenceRanges reads the relation lines of golden files, which end
// in "<resolution> <confidence> <scope>/<target kind>", and returns the lowest
// and highest confidence seen for each resolution.
func corpusConfidenceRanges(goldens []string) (map[string]confidenceRange, int) {
	ranges := map[string]confidenceRange{}
	relations := 0
	for _, golden := range goldens {
		for _, line := range strings.Split(golden, "\n") {
			fields := strings.Fields(line)
			if len(fields) < 6 || fields[0] != strings.ToUpper(fields[0]) || !slices.Contains(fields, "->") || !strings.Contains(fields[len(fields)-1], "/") {
				continue
			}
			confidence, err := strconv.ParseFloat(fields[len(fields)-2], 64)
			if err != nil {
				continue
			}
			resolution := fields[len(fields)-3]
			relations++
			current, seen := ranges[resolution]
			if !seen {
				current = confidenceRange{confidence, confidence}
			}
			current.low = math.Min(current.low, confidence)
			current.high = math.Max(current.high, confidence)
			ranges[resolution] = current
		}
	}
	return ranges, relations
}

// documentedConfidenceRanges reads the "Resolution" table: resolution, lowest
// and highest confidence.
func documentedConfidenceRanges(t *testing.T, markdown string) (map[string]confidenceRange, []string) {
	t.Helper()
	ranges := map[string]confidenceRange{}
	var listed []string
	for _, row := range markdownTableRows(markdown, "Resolution") {
		resolution := firstCodeWord(row[0])
		if resolution == "" || len(row) < 3 {
			continue
		}
		low, errLow := strconv.ParseFloat(row[1], 64)
		high, errHigh := strconv.ParseFloat(row[2], 64)
		if errLow != nil || errHigh != nil {
			t.Fatalf("confidence row for %s does not hold two numbers: %v", resolution, row)
		}
		listed = append(listed, resolution)
		ranges[resolution] = confidenceRange{low, high}
	}
	return ranges, listed
}

// TestConfidenceTableMatchesCorpus fails when the confidence table in
// docs/snapshot-format.md and the relations the fixture corpus records
// disagree: a resolution without a row, a row for a resolution the corpus never
// shows, or a bound that is not the lowest or highest confidence recorded.
func TestConfidenceTableMatchesCorpus(t *testing.T) {
	t.Parallel()
	var goldens []string
	for _, dir := range []string{"cases", "corpus"} {
		paths, err := filepath.Glob(filepath.Join(docsRepoRoot, "internal", "corpus", "testdata", dir, "*.golden"))
		if err != nil {
			t.Fatal(err)
		}
		for _, path := range paths {
			data, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			goldens = append(goldens, string(data))
		}
	}
	observed, relations := corpusConfidenceRanges(goldens)
	if len(goldens) < 1000 || relations < 10000 {
		t.Fatalf("read %d golden files and %d relations; the corpus scan is broken", len(goldens), relations)
	}
	documented, listed := documentedConfidenceRanges(t, readRepoDoc(t, "docs/snapshot-format.md"))
	resolutions := make([]string, 0, len(observed))
	for resolution := range observed {
		resolutions = append(resolutions, resolution)
	}
	missing, extra, repeated := setDrift(resolutions, listed)
	for _, resolution := range missing {
		got := observed[resolution]
		t.Errorf("the corpus records resolution %s (confidence %g to %g) but docs/snapshot-format.md has no row for it", resolution, got.low, got.high)
	}
	for _, resolution := range extra {
		t.Errorf("docs/snapshot-format.md has a confidence row for %s, which no corpus relation uses", resolution)
	}
	for _, resolution := range repeated {
		t.Errorf("docs/snapshot-format.md has more than one confidence row for %s", resolution)
	}
	for resolution, want := range observed {
		got, ok := documented[resolution]
		if ok && (!nearlyEqual(got.low, want.low) || !nearlyEqual(got.high, want.high)) {
			t.Errorf("docs/snapshot-format.md gives %s confidence %g to %g; the corpus records %g to %g", resolution, got.low, got.high, want.low, want.high)
		}
	}
}

func nearlyEqual(a, b float64) bool { return math.Abs(a-b) < 1e-9 }

func TestConfidenceRangesReadRelationLinesOnly(t *testing.T) {
	t.Parallel()
	golden := strings.Join([]string{
		"stats files=1 parsed=1 symbols=2 relations=3 partial_failures=0 completeness=ok",
		`symbol Go:a b.go:function:F 1-2 "func F() -> int" qualified "F"`,
		"CALLS Go:a.go:function:F -> Go:a.go:function:G exact 1 file/symbol",
		"CALLS Go:a b.go:function:F -> Go:c.go:function:H import_resolved 0.85 module/symbol",
		"X-ENTIRE:REFERENCES Go:a.go:function:F -> Go:c.go:function:H import_resolved 0.7 module/symbol",
		"records sha256 0000",
	}, "\n")
	got, relations := corpusConfidenceRanges([]string{golden})
	if relations != 3 || got["exact"] != (confidenceRange{1, 1}) || got["import_resolved"] != (confidenceRange{0.7, 0.85}) || len(got) != 2 {
		t.Fatalf("ranges = %v from %d relations", got, relations)
	}
	documented, listed := documentedConfidenceRanges(t, "| Resolution | Lowest | Highest | Meaning |\n| --- | --- | --- | --- |\n| `exact` | 1 | 1 | x |")
	if !slices.Equal(listed, []string{"exact"}) || documented["exact"] != (confidenceRange{1, 1}) {
		t.Fatalf("documented = %v %v", listed, documented)
	}
}
