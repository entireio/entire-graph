package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// tree-sitter's vendored array.h: the __cplusplus guard makes the header C++,
// and its typedef names a function-like macro in type position.
const riskMacroTypedefHeader = "#ifdef __cplusplus\nextern \"C\" {\n#endif\n#define Array(T) struct { T *contents; unsigned size; }\ntypedef Array(void) Array;\nstatic inline void array_grow(Array *self) {}\n#ifdef __cplusplus\n}\n#endif\n"

const riskSettingsJSON = "{\n  \"hooks\": {\n    \"command\": \"a\",\n    \"timeout\": 10\n  }\n}\n"

// Go code that calls functions named like the JSON keys, so a short-name
// match would find dependents for them.
const riskKeyNamesGo = "package main\n\nfunc command() {}\n\nfunc timeout() {}\n\nfunc main() { command(); timeout(); command(); timeout() }\n"

func riskText(t *testing.T, repo string) string {
	t.Helper()
	out, err := runCLIInRepo(t, repo, "risk", "--format", "text")
	if err != nil {
		t.Fatalf("risk text: %v", err)
	}
	return out
}

// A settings-only change beside a header that once failed to parse: no failed
// file to name, no per-entity caveat, and no JSON key rated above LOW.
func TestRiskSettingsChangeBesideMacroTypedefHeader(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"inc/array.h":   riskMacroTypedefHeader,
		"settings.json": riskSettingsJSON,
		"main.go":       riskKeyNamesGo,
	})
	commitRiskScopeChange(t, repo, map[string]string{
		"settings.json": strings.NewReplacer(`"a"`, `"b"`, "10", "20").Replace(riskSettingsJSON),
	})
	report := riskJSON(t, repo)
	if len(report.PartialFailures) != 0 || report.PartialFailureScope != "" {
		t.Fatalf("partial failures = %+v (scope %q); the header must parse", report.PartialFailures, report.PartialFailureScope)
	}
	if len(report.Entries) == 0 {
		t.Fatal("no entries for the changed JSON keys")
	}
	for _, entry := range report.Entries {
		if entry.FilePath != "settings.json" {
			t.Fatalf("unexpected entry %+v", entry)
		}
		if entry.Level != riskLow && entry.Level != riskNotAssessed {
			t.Fatalf("%s rated %q from name matches", entry.Name, entry.Level)
		}
		if len(entry.Limitations) != 0 {
			t.Fatalf("%s limitations = %v", entry.Name, entry.Limitations)
		}
	}
	text := riskText(t, repo)
	if strings.Contains(strings.ToLower(text), "partial failure") {
		t.Fatalf("text mentions partial failures:\n%s", text)
	}
}

// The control: a C file with a real syntax error calls a changed C function,
// so that function keeps the caveat. A Python failure cannot hold a caller of
// either changed function and is named once, not once per entity.
func TestRiskScopesPartialFailuresToEntities(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"lib.c":    "int helper(int x) { return x + 1; }\n",
		"broken.c": "int helper(int x);\nint use(void) { return helper(1) +; }\nint other( {\n",
		"tool.py":  "def f(:\n  pass\n",
		"main.go":  "package main\n\nfunc gofn() int { return 1 }\n\nfunc main() { gofn() }\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{
		"lib.c":   "int helper(int x) { return x + 2; }\n",
		"main.go": "package main\n\nfunc gofn() int { return 2 }\n\nfunc main() { gofn() }\n",
	})
	report := riskJSON(t, repo)
	limitations := map[string][]string{}
	for _, entry := range report.Entries {
		limitations[entry.Name] = entry.Limitations
	}
	if got := strings.Join(limitations["helper"], "\n"); !strings.Contains(got, "broken.c") || strings.Contains(got, "tool.py") {
		t.Fatalf("helper limitations = %v; want broken.c and not tool.py", limitations["helper"])
	}
	for _, limitation := range limitations["gofn"] {
		if strings.Contains(limitation, "could not fully read") {
			t.Fatalf("gofn limitations = %v; no failed file can hold a Go caller", limitations["gofn"])
		}
	}
	if report.PartialFailureScope != "entities" {
		t.Fatalf("scope = %q, want entities", report.PartialFailureScope)
	}
	var listed []string
	for _, failure := range report.PartialFailures {
		listed = append(listed, failure.FilePath)
	}
	// JSON lists every failure, whether or not the diff warns about the file.
	if !slices.Contains(listed, "tool.py") || !slices.Contains(listed, "broken.c") {
		t.Fatalf("partial failures = %v; want tool.py and broken.c", listed)
	}
	text := riskText(t, repo)
	if strings.Count(text, "tool.py") != 1 {
		t.Fatalf("tool.py should be named once:\n%s", text)
	}
	// broken.c is named under WARNINGS (with the diff's effect) and in the
	// helper limitation, but not a second time under PARTIAL FAILURES.
	if strings.Count(text, "E_PARSE_ERROR broken.c") != 1 || !strings.Contains(text, "1 more listed under WARNINGS") {
		t.Fatalf("broken.c should be listed once:\n%s", text)
	}
}

// Failures that no changed entity can depend on are repository-wide: listed
// once at the top, with no limitation on any entity.
func TestRiskRepositoryWidePartialFailures(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"tool.py": "def f(:\n  pass\n",
		"main.go": riskScopeGo,
	})
	commitRiskScopeChange(t, repo, map[string]string{
		"main.go": strings.Replace(riskScopeGo, "return 1", "return 2", 1),
	})
	report := riskJSON(t, repo)
	if report.PartialFailureScope != "repository" || len(report.PartialFailures) != 1 || report.PartialFailures[0].FilePath != "tool.py" {
		t.Fatalf("scope = %q, failures = %+v", report.PartialFailureScope, report.PartialFailures)
	}
	for _, entry := range report.Entries {
		if len(entry.Limitations) != 0 {
			t.Fatalf("%s limitations = %v", entry.Name, entry.Limitations)
		}
	}
	text := riskText(t, repo)
	if !strings.Contains(text, "repository-wide") || strings.Index(text, "tool.py") > strings.Index(text, "Target") {
		t.Fatalf("want the repository-wide failure named before the entities:\n%s", text)
	}
}

func TestRiskPartialFailureListIsCappedAndScoped(t *testing.T) {
	var snapshot sem.ProviderSnapshot
	for i := range riskPartialFailureLimit + 2 {
		path := fmt.Sprintf("scripts/s%02d.py", i)
		snapshot.Files = append(snapshot.Files, sem.FileRecord{ID: path, Path: path, Language: "Python"})
		snapshot.Header.PartialFailures = append(snapshot.Header.PartialFailures, sem.PartialFailure{Code: "E_PARSE_ERROR", FilePath: path, Detail: "syntax error"})
	}
	snapshot.Files = append(snapshot.Files, sem.FileRecord{ID: "main.go", Path: "main.go", Language: "Go"})
	scope := newRiskFailureScope(snapshot)
	if files := scope.applicableTo("main.go", "Go"); len(files) != 0 {
		t.Fatalf("Python failures applied to Go: %v", files)
	}
	report := riskReport{PartialFailures: []sem.PartialFailure{}}
	scope.report(&report)
	if len(report.PartialFailures) != riskPartialFailureLimit || report.PartialFailuresOmitted != 2 || report.PartialFailureScope != "repository" {
		t.Fatalf("listed %d, omitted %d, scope %q", len(report.PartialFailures), report.PartialFailuresOmitted, report.PartialFailureScope)
	}
	var out bytes.Buffer
	writeRiskPartialFailures(&out, report)
	if !strings.Contains(out.String(), "12 files") || !strings.Contains(out.String(), "and 2 more not listed") {
		t.Fatalf("text:\n%s", out.String())
	}

	// A snapshot-wide failure can hide anything, so it applies everywhere.
	snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_BUDGET", EffectScope: "snapshot"}}
	if files := newRiskFailureScope(snapshot).applicableTo("main.go", "Go"); len(files) != 1 {
		t.Fatalf("snapshot-wide failure applied to %v", files)
	}
}

// A relation between the entity's file and a failed file in another language
// family is enough to qualify the entity.
func TestRiskPartialFailureAppliesToRelatedFiles(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Files: []sem.FileRecord{
			{ID: "f:main.go", Path: "main.go", Language: "Go"},
			{ID: "f:gen.py", Path: "gen.py", Language: "Python"},
		},
		Symbols:   []sem.SymbolRecord{{ID: "s:gen", FilePath: "gen.py"}},
		Relations: []sem.RelationRecord{{Type: "IMPORTS", FromID: "f:main.go", ToID: "s:gen"}},
	}
	snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "gen.py"}}
	if files := newRiskFailureScope(snapshot).applicableTo("main.go", "Go"); len(files) != 1 || files[0] != "gen.py" {
		t.Fatalf("related failure applied as %v", files)
	}
}

// The streamed header precedes the totals; it says so, and the merged header
// a command reads does not.
func TestSnapshotLeanHeaderSaysTotalsAreInTheSummary(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"main.go": riskScopeGo, "tool.py": "def f(:\n  pass\n"})
	out, err := runCLIInRepo(t, repo, "snapshot", "--format", "ndjson")
	if err != nil {
		t.Fatalf("snapshot: %v", err)
	}
	lines := strings.Split(strings.TrimSpace(out), "\n")
	var header, summary map[string]any
	if err := json.Unmarshal([]byte(lines[0]), &header); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal([]byte(lines[len(lines)-1]), &summary); err != nil {
		t.Fatal(err)
	}
	if summary["record_type"] != "summary" || len(summary["partial_failures"].([]any)) == 0 {
		t.Fatalf("summary = %v", summary)
	}
	if header["totals_in_summary"] != true {
		t.Fatalf("header totals_in_summary = %v; the summary holds %v", header["totals_in_summary"], summary["partial_failures"])
	}
	snapshot, err := sem.BuildProviderSnapshotWithOptions(t.Context(), repo, "test", sem.ProviderSnapshotOptions{NoNetwork: true})
	if err != nil {
		t.Fatal(err)
	}
	if snapshot.Header.TotalsInSummary || len(snapshot.Header.PartialFailures) == 0 {
		t.Fatalf("merged header totals_in_summary=%v failures=%v", snapshot.Header.TotalsInSummary, snapshot.Header.PartialFailures)
	}
}

// With evidence omitted (a --head that is not the checkout) the failures are
// still scoped, so a same-language failure is not called repository-wide.
func TestRiskPartialFailureScopeWithoutEvidence(t *testing.T) {
	diff := sem.Result{Files: []sem.FileChange{{Path: "lib.c", Language: "C", Changes: []sem.EntityChange{{Name: "helper", Kind: "function", Type: "body_changed"}}}}}
	snapshot := sem.ProviderSnapshot{Files: []sem.FileRecord{
		{ID: "f:lib.c", Path: "lib.c", Language: "C"},
		{ID: "f:broken.c", Path: "broken.c", Language: "C"},
	}}
	snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "broken.c"}}
	report := buildRiskReport(diff, snapshot, riskFlags{MaxEntities: defaultRiskMaxEntities}, nil, false, "graph evidence was omitted because the requested --head is not the current committed checkout")
	if report.PartialFailureScope != "entities" {
		t.Fatalf("scope = %q, want entities", report.PartialFailureScope)
	}
	var out bytes.Buffer
	if err := writeRiskText(&out, report); err != nil {
		t.Fatal(err)
	}
	if strings.Contains(out.String(), "repository-wide") {
		t.Fatalf("text calls a same-language failure repository-wide:\n%s", out.String())
	}
}

// A relation to an external endpoint recorded in the failed file joins it to
// the entity's file too.
func TestRiskPartialFailureRelatedThroughExternalEndpoint(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Files: []sem.FileRecord{
			{ID: "f:main.go", Path: "main.go", Language: "Go"},
			{ID: "f:gen.py", Path: "gen.py", Language: "Python"},
		},
		Externals: []sem.ExternalRecord{{ID: "external:symbol:gen", FilePath: "gen.py"}},
		Relations: []sem.RelationRecord{{Type: "CALLS", FromID: "f:main.go", ToID: "external:symbol:gen"}},
	}
	snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "gen.py"}}
	if files := newRiskFailureScope(snapshot).applicableTo("main.go", "Go"); len(files) != 1 {
		t.Fatalf("external-endpoint relation applied as %v", files)
	}
}

// A key in a semantic data format (YAML) that another YAML file also uses is
// not raised by name matches.
func TestRiskYAMLKeySharedWithAnotherFileStaysLow(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"a.yaml": "server:\n  timeout: 10\n",
		"b.yaml": "server:\n  port: 1\n",
		"c.yaml": "server:\n  port: 2\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{"a.yaml": "server:\n  timeout: 20\n"})
	report := riskJSON(t, repo)
	if len(report.Entries) == 0 {
		t.Fatal("no entries for the changed YAML key")
	}
	for _, entry := range report.Entries {
		if entry.DependentsCount != 0 || entry.Level != riskLow && entry.Level != riskNotAssessed {
			t.Fatalf("%s: dependents %d, level %q", entry.Name, entry.DependentsCount, entry.Level)
		}
	}
}
