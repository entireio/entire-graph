package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"maps"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

// runCLIInRepo runs one command against repo with a private cache.
func runCLIInRepo(t *testing.T, repo string, args ...string) (string, error) {
	t.Helper()
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &stdout, Stderr: &stderr}, args)
	if err != nil {
		return stdout.String(), err
	}
	return stdout.String(), nil
}

func newRiskScopeRepo(t *testing.T, files map[string]string) string {
	t.Helper()
	repo := testenv.FixtureDir(t)
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	for path, content := range files {
		write(t, repo, path, content)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	return repo
}

func commitRiskScopeChange(t *testing.T, repo string, files map[string]string) {
	t.Helper()
	for path, content := range files {
		write(t, repo, path, content)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "change")
}

func riskJSON(t *testing.T, repo string, args ...string) riskReport {
	t.Helper()
	out, err := runCLIInRepo(t, repo, append([]string{"risk", "--format", "json"}, args...)...)
	if err != nil {
		t.Fatalf("risk %v: %v", args, err)
	}
	var report riskReport
	if err := json.Unmarshal([]byte(out), &report); err != nil {
		t.Fatalf("risk JSON: %v\n%s", err, out)
	}
	return report
}

const riskScopeGo = "package main\n\nfunc Target() int { return 1 }\n\nfunc Use() int { return Target() }\n"

// A commit that touches only languages the graph inventories (CoffeeScript and
// CSS) has entities but no relationship evidence, so it must not print a risk
// level. It used to print LOW, which reads as "checked and safe".
func TestRiskInventoryOnlyChangesetIsNotAssessed(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"app.coffee": "square = (x) -> x * x\n",
		"style.css":  ".a { color: red; }\n",
		"main.go":    riskScopeGo,
	})
	commitRiskScopeChange(t, repo, map[string]string{
		"app.coffee": "square = (x) -> x * x * 1\ncube = (x) -> x * x * x\n",
		"style.css":  ".a { color: blue; }\n.b { margin: 0; }\n",
	})
	report := riskJSON(t, repo)
	if report.OverallRisk != riskNotAssessed || report.NotAssessedReason == "" {
		t.Fatalf("overall = %q, reason = %q; want not_assessed with a reason", report.OverallRisk, report.NotAssessedReason)
	}
	if report.EntitiesChanged == 0 || report.EntitiesAnalyzed != 0 || report.EntitiesNotAssessed != report.EntitiesChanged {
		t.Fatalf("changed=%d analyzed=%d not_assessed=%d", report.EntitiesChanged, report.EntitiesAnalyzed, report.EntitiesNotAssessed)
	}
	for _, language := range []string{"CoffeeScript", "CSS"} {
		if !strings.Contains(report.NotAssessedReason, language) {
			t.Errorf("reason %q does not name %s", report.NotAssessedReason, language)
		}
	}
	for _, entry := range report.Entries {
		if entry.Level != riskNotAssessed {
			t.Errorf("%s level = %q, want not_assessed", entry.Name, entry.Level)
		}
	}
	text, err := runCLIInRepo(t, repo, "risk")
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(text, "CHANGESET RISK: NOT ASSESSED") || !strings.Contains(text, "Not assessed: ") || strings.Contains(text, "LOW") {
		t.Fatalf("text output:\n%s", text)
	}
}

// The control: a Go change in the same kind of repository still gets a level.
func TestRiskSemanticChangeIsStillAssessed(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"main.go": riskScopeGo, "style.css": ".a { color: red; }\n"})
	commitRiskScopeChange(t, repo, map[string]string{
		"main.go":   strings.Replace(riskScopeGo, "return 1", "return 2", 1),
		"style.css": ".a { color: blue; }\n",
	})
	report := riskJSON(t, repo)
	if report.OverallRisk != riskMedium || report.NotAssessedReason != "" {
		t.Fatalf("overall = %q, reason = %q; want medium", report.OverallRisk, report.NotAssessedReason)
	}
	if report.EntitiesAnalyzed != 1 || report.EntitiesNotAssessed != 1 {
		t.Fatalf("analyzed=%d not_assessed=%d, want 1 and 1", report.EntitiesAnalyzed, report.EntitiesNotAssessed)
	}
	if !strings.Contains(strings.Join(report.Limitations, "\n"), "CSS") {
		t.Fatalf("limitations do not disclose the unassessed CSS entity: %q", report.Limitations)
	}
}

// An empty range has nothing to judge, whichever way it is written.
func TestRiskEmptyRangeIsNotAssessed(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"main.go": riskScopeGo})
	for _, args := range [][]string{{"HEAD..HEAD"}, {"--base", "HEAD", "--head", "HEAD"}} {
		report := riskJSON(t, repo, args...)
		if report.OverallRisk != riskNotAssessed || report.NotAssessedReason != "no files changed between base and head" {
			t.Fatalf("%v: overall = %q, reason = %q", args, report.OverallRisk, report.NotAssessedReason)
		}
		if report.Base != "HEAD" || report.Head != "HEAD" {
			t.Fatalf("%v: base/head = %q/%q", args, report.Base, report.Head)
		}
	}
}

// A range that changes only files the diff has no parser for is not empty:
// the reason names the skipped files instead of claiming nothing changed.
func TestRiskUnsupportedOnlyChangeNamesSkippedFiles(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"main.go": riskScopeGo})
	commitRiskScopeChange(t, repo, map[string]string{"notes.txt": "hello\n"})
	report := riskJSON(t, repo)
	if want := "1 changed file was skipped because Entire Graph does not analyze it (listed as changed, not analysed)"; report.OverallRisk != riskNotAssessed || report.NotAssessedReason != want {
		t.Fatalf("overall = %q, reason = %q; want not_assessed, %q", report.OverallRisk, report.NotAssessedReason, want)
	}
}

func TestRiskNotAssessedReasonsAgreeInNumber(t *testing.T) {
	for _, tc := range []struct {
		files []sem.FileChange
		want  string
	}{
		{[]sem.FileChange{{Path: "a.go", Language: "Go"}}, "1 changed file contains no entities Entire Graph parses"},
		{[]sem.FileChange{{Path: "a.go", Language: "Go"}, {Path: "b.go", Language: "Go"}}, "2 changed files contain no entities Entire Graph parses"},
	} {
		report := buildRiskReport(sem.Result{Files: tc.files}, sem.ProviderSnapshot{}, riskFlags{MaxEntities: defaultRiskMaxEntities}, nil, false, "")
		if report.OverallRisk != riskNotAssessed || report.NotAssessedReason != tc.want {
			t.Errorf("overall = %q, reason = %q; want %q", report.OverallRisk, report.NotAssessedReason, tc.want)
		}
	}
}

// The diff's short-name dependent count includes test code. When the graph
// resolves every caller of a changed symbol to a test, those references must
// not raise its level: a symbol only tests call is LOW, as the help says.
func TestRiskTestOnlyReferencesDoNotRaiseTheLevel(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"main.go":      "package main\n\nfunc Target() int { return 1 }\n",
		"main_test.go": "package main\n\nimport \"testing\"\n\nfunc TestTarget(t *testing.T) {\n\tif Target() != 1 {\n\t\tt.Fatal()\n\t}\n}\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{"main.go": "package main\n\nfunc Target() int { return 1 + 0 }\n"})
	report := riskJSON(t, repo)
	if len(report.Entries) != 1 || report.Entries[0].Name != "Target" {
		t.Fatalf("entries = %#v", report.Entries)
	}
	entry := report.Entries[0]
	if entry.Evidence.DirectCallers != 0 || entry.Evidence.TestCallers != 1 {
		t.Fatalf("direct=%d tests=%d, want 0 and 1", entry.Evidence.DirectCallers, entry.Evidence.TestCallers)
	}
	if entry.Level != riskLow || report.OverallRisk != riskLow {
		t.Fatalf("entry level = %q, overall = %q, want low: %s", entry.Level, report.OverallRisk, entry.Inference)
	}
}

func TestParseRiskFlagsRange(t *testing.T) {
	flags, err := parseRiskFlags([]string{"main..topic"})
	if err != nil || flags.Base != "main" || flags.Head != "topic" {
		t.Fatalf("flags = %#v, err = %v", flags, err)
	}
	for _, args := range [][]string{
		{"main..topic", "--base", "x"},
		{"--head", "x", "main..topic"},
		{"a..b", "c..d"},
		{"..topic"},
		{"main..topic", "--checkpoint", "abc"},
		{"topic"},
	} {
		if _, err := parseRiskFlags(args); err == nil {
			t.Errorf("parseRiskFlags(%q) accepted", args)
		}
	}
}

// rustTestScopeFiles holds a target with two production callers, a test in an
// inline #[cfg(test)] module of the same file, and a test in a *_tests.rs file.
var rustTestScopeFiles = map[string]string{
	"Cargo.toml": "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
	"src/lib.rs": `mod helpers;
#[cfg(test)]
mod helpers_tests;

pub fn target(x: i32) -> i32 {
    x + 1
}

pub fn prod_caller() -> i32 {
    target(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_test() {
        assert_eq!(target(1), 2);
    }
}
`,
	"src/helpers.rs":       "pub fn helper() -> i32 {\n    crate::target(2)\n}\n",
	"src/helpers_tests.rs": "use crate::target;\n\n#[test]\nfn file_test() {\n    assert_eq!(target(3), 4);\n}\n",
}

func endpointNames(endpoints []neighborEndpoint) []string {
	names := []string{}
	for _, endpoint := range endpoints {
		names = append(names, endpoint.Name)
	}
	slices.Sort(names)
	return names
}

// A test that calls the changed symbol is a way to verify the change, not a
// caller it can break: risk counts it apart and recommends its file, and a
// Rust test in an inline #[cfg(test)] module or a *_tests.rs file is a test.
func TestRiskCountsRustTestCallersSeparately(t *testing.T) {
	repo := newRiskScopeRepo(t, rustTestScopeFiles)
	commitRiskScopeChange(t, repo, map[string]string{"src/lib.rs": strings.Replace(rustTestScopeFiles["src/lib.rs"], "x + 1", "x + 1 + 0", 1)})
	report := riskJSON(t, repo)
	if len(report.Entries) != 1 || report.Entries[0].Name != "target" {
		t.Fatalf("entries = %#v", report.Entries)
	}
	evidence := report.Entries[0].Evidence
	if evidence.DirectCallers != 2 || evidence.TestCallers != 2 {
		t.Fatalf("direct=%d tests=%d, want 2 production callers and 2 tests: %#v", evidence.DirectCallers, evidence.TestCallers, evidence)
	}
	if got := endpointNames(evidence.TopCallers); !slices.Equal(got, []string{"helper", "prod_caller"}) {
		t.Errorf("production callers = %q", got)
	}
	if got := endpointNames(evidence.TopTestCallers); !slices.Equal(got, []string{"file_test", "inline_test"}) {
		t.Errorf("test callers = %q", got)
	}
	if !slices.Equal(report.RecommendedTests, []string{"src/helpers_tests.rs", "src/lib.rs"}) {
		t.Errorf("recommended tests = %q", report.RecommendedTests)
	}
}

// neighbors and impact list Rust tests apart from production callers and drop
// them under --exclude-tests, on both the committed-tree (focused store) and the
// working-tree load paths.
func TestRustTestCallersAreTestsInNeighborsAndImpact(t *testing.T) {
	repo := newRiskScopeRepo(t, rustTestScopeFiles)
	for _, mode := range [][]string{{"--head"}, {}} {
		text, err := runCLIInRepo(t, repo, append([]string{"neighbors", "--symbol", "target", "--direction", "in", "--format", "agent"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		production, tests, found := strings.Cut(text, "Test callers:")
		if !found || strings.Contains(production, "inline_test") || strings.Contains(production, "file_test") ||
			!strings.Contains(tests, "inline_test") || !strings.Contains(tests, "file_test") || !strings.Contains(production, "prod_caller") {
			t.Fatalf("%v neighbors did not separate test callers:\n%s", mode, text)
		}
		text, err = runCLIInRepo(t, repo, append([]string{"neighbors", "--symbol", "target", "--direction", "in", "--format", "agent", "--exclude-tests"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(text, "inline_test") || strings.Contains(text, "file_test") || !strings.Contains(text, "prod_caller") {
			t.Fatalf("%v neighbors --exclude-tests kept a test or lost a caller:\n%s", mode, text)
		}

		out, err := runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "target", "--format", "json"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		var response impactResponse
		if err := json.Unmarshal([]byte(out), &response); err != nil {
			t.Fatal(err)
		}
		if response.Callers.Direct != 4 || response.Callers.Tests != 2 || response.Callers.TestsDirect != 2 {
			t.Fatalf("%v impact callers: direct=%d tests=%d tests_direct=%d", mode, response.Callers.Direct, response.Callers.Tests, response.Callers.TestsDirect)
		}
		for _, entry := range response.Callers.Entries {
			if want := entry.Endpoint.Name == "inline_test" || entry.Endpoint.Name == "file_test"; entry.Endpoint.Test != want {
				t.Errorf("%v impact %s test = %v", mode, entry.Endpoint.Name, entry.Endpoint.Test)
			}
		}
		text, err = runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "target", "--exclude-tests"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(text, "inline_test") || strings.Contains(text, "file_test") || !strings.Contains(text, "2 production callers") {
			t.Fatalf("%v impact --exclude-tests:\n%s", mode, text)
		}
	}
}

// Under a byte budget neighbors switches to its compact form, which has no
// "Test callers:" header, so each test caller carries a [test] mark and comes
// after the production callers. The budget is below the full form of the two
// production callers alone (about 470 bytes), so --exclude-tests is compact too.
func TestRustTestCallersAreMarkedInCompactNeighbors(t *testing.T) {
	repo := newRiskScopeRepo(t, rustTestScopeFiles)
	for _, mode := range [][]string{{"--head"}, {}} {
		args := append([]string{"neighbors", "--symbol", "target", "--direction", "in", "--format", "agent", "--max-context-bytes", "400"}, mode...)
		text, err := runCLIInRepo(t, repo, args...)
		if err != nil {
			t.Fatal(err)
		}
		if !strings.HasPrefix(text, "!output-truncated") || strings.Contains(text, "Test callers:") {
			t.Fatalf("%v neighbors did not use the compact form:\n%s", mode, text)
		}
		var order []string
		for _, line := range strings.Split(text, "\n") {
			if !strings.HasPrefix(line, "< ") {
				continue
			}
			name := strings.Fields(line)[1]
			isTest := name == "inline_test" || name == "file_test"
			if strings.HasSuffix(line, " [test]") != isTest {
				t.Errorf("%v compact line %q: test mark should be %v", mode, line, isTest)
			}
			order = append(order, name)
		}
		if len(order) != 4 || slices.Index(order, "inline_test") < 2 || slices.Index(order, "file_test") < 2 {
			t.Fatalf("%v compact callers = %q, want the two production callers before the two tests:\n%s", mode, order, text)
		}
		text, err = runCLIInRepo(t, repo, append(args, "--exclude-tests")...)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(text, "[test]") || strings.Contains(text, "inline_test") || !strings.Contains(text, "< prod_caller") {
			t.Fatalf("%v compact neighbors --exclude-tests:\n%s", mode, text)
		}
	}
}

func TestTestScopedSymbolIDsRequiresScopeEvidence(t *testing.T) {
	ids := sem.TestScopedSymbolIDs([]sem.RelationRecord{
		{FromID: "scoped", ToID: "target", Type: "TESTS", Evidence: []sem.Evidence{{Kind: sem.TestScopeEvidenceKind}, {Kind: "call_site"}}},
		// A naming-convention TESTS edge can come from a production function
		// named testConnection; it does not make its source test code.
		{FromID: "convention", ToID: "target", Type: "TESTS", Evidence: []sem.Evidence{{Kind: "naming"}}},
		{FromID: "caller", ToID: "target", Type: "CALLS", Evidence: []sem.Evidence{{Kind: sem.TestScopeEvidenceKind}}},
	})
	if len(ids) != 1 || !ids["scoped"] {
		t.Fatalf("ids = %v, want only scoped", ids)
	}
}

// rustTestHelperFiles reaches target through a helper twice: a production
// function through a production helper (the control), and a #[test] through a
// helper in its own #[cfg(test)] module, whose only resolved call stays inside
// the module.
var rustTestHelperFiles = map[string]string{
	"Cargo.toml": "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
	"src/lib.rs": `pub fn target(x: i32) -> i32 {
    x + 1
}

fn prod_helper() -> i32 {
    target(7)
}

pub fn prod_indirect() -> i32 {
    prod_helper()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> i32 {
        target(5)
    }

    #[test]
    fn indirect_test() {
        assert_eq!(setup(), 6);
    }
}
`,
}

// Test code is a matter of where a function is declared, not what it calls: a
// #[test] that reaches the changed symbol only through a helper in its own
// #[cfg(test)] module is a test caller, and the helper is test code that is
// never recommended as a test to run. The production chain stays production.
func TestRiskCountsRustTestsReachedThroughTestHelpers(t *testing.T) {
	repo := newRiskScopeRepo(t, rustTestHelperFiles)
	commitRiskScopeChange(t, repo, map[string]string{"src/lib.rs": strings.Replace(rustTestHelperFiles["src/lib.rs"], "x + 1", "x + 1 + 0", 1)})
	report := riskJSON(t, repo)
	if len(report.Entries) != 1 || report.Entries[0].Name != "target" {
		t.Fatalf("entries = %#v", report.Entries)
	}
	evidence := report.Entries[0].Evidence
	if evidence.DirectCallers != 1 || evidence.TransitiveCallers != 1 || evidence.TestCallers != 2 {
		t.Fatalf("direct=%d transitive=%d tests=%d, want 1, 1 and 2: %#v", evidence.DirectCallers, evidence.TransitiveCallers, evidence.TestCallers, evidence)
	}
	if got := endpointNames(evidence.TopCallers); !slices.Equal(got, []string{"prod_helper", "prod_indirect"}) {
		t.Errorf("production callers = %q", got)
	}
	if got := endpointNames(evidence.TopTestCallers); !slices.Equal(got, []string{"indirect_test", "setup"}) {
		t.Errorf("test callers = %q", got)
	}
	if !slices.Equal(report.RecommendedTests, []string{"src/lib.rs"}) {
		t.Errorf("recommended tests = %q", report.RecommendedTests)
	}
}

func TestRustTestsReachedThroughTestHelpersInNeighborsAndImpact(t *testing.T) {
	repo := newRiskScopeRepo(t, rustTestHelperFiles)
	for _, mode := range [][]string{{"--head"}, {}} {
		text, err := runCLIInRepo(t, repo, append([]string{"neighbors", "--symbol", "target", "--direction", "in", "--format", "agent"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		production, tests, found := strings.Cut(text, "Test callers:")
		if !found || strings.Contains(production, "setup") || !strings.Contains(tests, "setup") || !strings.Contains(production, "prod_helper") {
			t.Fatalf("%v neighbors did not list the test helper as test code:\n%s", mode, text)
		}
		text, err = runCLIInRepo(t, repo, append([]string{"neighbors", "--symbol", "target", "--direction", "in", "--format", "agent", "--exclude-tests"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(text, "setup") || !strings.Contains(text, "prod_helper") {
			t.Fatalf("%v neighbors --exclude-tests kept test code or lost a caller:\n%s", mode, text)
		}

		out, err := runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "target", "--format", "json"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		var response impactResponse
		if err := json.Unmarshal([]byte(out), &response); err != nil {
			t.Fatal(err)
		}
		if response.Callers.Direct != 2 || response.Callers.Transitive != 2 || response.Callers.Tests != 2 || response.Callers.TestsDirect != 1 {
			t.Fatalf("%v impact callers: direct=%d transitive=%d tests=%d tests_direct=%d", mode, response.Callers.Direct, response.Callers.Transitive, response.Callers.Tests, response.Callers.TestsDirect)
		}
		for _, entry := range response.Callers.Entries {
			name := entry.Endpoint.Name
			if want := name == "indirect_test" || name == "setup"; entry.Endpoint.Test != want {
				t.Errorf("%v impact %s test = %v", mode, name, entry.Endpoint.Test)
			}
			if want := name == "setup"; entry.Endpoint.TestSupport != want {
				t.Errorf("%v impact %s test_support = %v", mode, name, entry.Endpoint.TestSupport)
			}
		}
		text, err = runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "target"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		callers, rest, _ := strings.Cut(text, "Tests (1) — run these after editing:")
		tests, helpers, _ := strings.Cut(rest, "Test helpers (1)")
		if !strings.Contains(callers, "prod_indirect") || strings.Contains(callers, "indirect_test (") || strings.Contains(callers, "setup") ||
			!strings.Contains(tests, "indirect_test") || strings.Contains(tests, "setup (") || !strings.Contains(helpers, "setup") {
			t.Fatalf("%v impact text did not separate tests, test helpers and callers:\n%s", mode, text)
		}
		text, err = runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "target", "--exclude-tests"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(text, "indirect_test") || strings.Contains(text, "setup") || !strings.Contains(text, "2 production callers") {
			t.Fatalf("%v impact --exclude-tests:\n%s", mode, text)
		}
		// Past two hops impact walks dependency paths, which must drop the
		// test helper too.
		text, err = runCLIInRepo(t, repo, append([]string{"impact", "--symbol", "target", "--depth", "all", "--exclude-tests"}, mode...)...)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(text, "setup") || strings.Contains(text, "indirect_test") || !strings.Contains(text, "prod_indirect") {
			t.Fatalf("%v impact --depth all --exclude-tests kept test code or lost a dependent:\n%s", mode, text)
		}
	}
}

func TestTestScopedSymbolIDsSeparatesTestSupport(t *testing.T) {
	file := "repo:file:src/lib.rs"
	relations := []sem.RelationRecord{
		{FromID: "helper", ToID: file, Type: "TESTS", Evidence: []sem.Evidence{{Kind: sem.TestSupportEvidenceKind}}},
		{FromID: "test", ToID: file, Type: "TESTS", Evidence: []sem.Evidence{{Kind: sem.TestScopeEvidenceKind}}},
		{FromID: "test", ToID: "target", Type: "TESTS", Evidence: []sem.Evidence{{Kind: sem.TestScopeEvidenceKind}, {Kind: "call_site"}}},
	}
	ids := sem.TestScopedSymbolIDs(relations)
	if len(ids) != 2 || ids["helper"] || !ids["test"] {
		t.Fatalf("ids = %v, want helper as support (false) and test as a test (true)", ids)
	}
	if !sem.IsTestSupportRelation(relations[0]) || sem.IsTestSupportRelation(relations[1]) || sem.IsTestSupportRelation(relations[2]) {
		t.Fatal("IsTestSupportRelation must match only the support marker")
	}
}

// rustTestScopeProfileFiles is rustTestScopeFiles with a setup helper in the
// inline #[cfg(test)] module and, as the control, a function in a plain module
// without #[cfg(test)].
var rustTestScopeProfileFiles = func() map[string]string {
	files := maps.Clone(rustTestScopeFiles)
	files["src/lib.rs"] = strings.Replace(strings.Replace(files["src/lib.rs"], `#[cfg(test)]
mod tests {
    use super::*;
`, `mod plain {
    pub fn plain_caller() -> i32 {
        super::target(5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_helper() -> i32 {
        target(4)
    }
`, 1), "assert_eq!(target(1), 2);", "assert_eq!(target(1), 2);\n        assert_eq!(setup_helper(), 5);", 1)
	return files
}()

// Under --profile fast, as under full, a function in an inline #[cfg(test)]
// module is test code: neighbors, impact and risk list the test under tests
// and its helper as test support, never as production callers, and
// --exclude-tests drops both. A function in a plain module stays a caller.
func TestRustInlineTestsAreTestsInEveryProfile(t *testing.T) {
	if !strings.Contains(rustTestScopeProfileFiles["src/lib.rs"], "fn setup_helper") || !strings.Contains(rustTestScopeProfileFiles["src/lib.rs"], "mod plain") {
		t.Fatal("fixture was not extended")
	}
	repo := newRiskScopeRepo(t, rustTestScopeProfileFiles)
	commitRiskScopeChange(t, repo, map[string]string{"src/lib.rs": strings.Replace(rustTestScopeProfileFiles["src/lib.rs"], "x + 1", "x + 1 + 0", 1)})
	testCode := []string{"inline_test", "setup_helper", "file_test"}
	for _, profile := range []string{"fast", "full"} {
		for _, mode := range [][]string{{"--head"}, {}} {
			label := fmt.Sprintf("%s %v", profile, mode)
			args := func(extra ...string) []string {
				return append(append(extra, "--profile", profile), mode...)
			}
			text, err := runCLIInRepo(t, repo, args("neighbors", "--symbol", "target", "--direction", "in", "--format", "agent")...)
			if err != nil {
				t.Fatal(err)
			}
			production, tests, found := strings.Cut(text, "Test callers:")
			if !found || !strings.Contains(production, "prod_caller") || !strings.Contains(production, "plain_caller") {
				t.Fatalf("%s neighbors lost a production caller:\n%s", label, text)
			}
			for _, name := range testCode {
				if strings.Contains(production, name) || !strings.Contains(tests, name) {
					t.Fatalf("%s neighbors did not list %s as test code:\n%s", label, name, text)
				}
			}
			text, err = runCLIInRepo(t, repo, args("neighbors", "--symbol", "target", "--direction", "in", "--format", "agent", "--exclude-tests")...)
			if err != nil {
				t.Fatal(err)
			}
			for _, name := range testCode {
				if strings.Contains(text, name) {
					t.Fatalf("%s neighbors --exclude-tests kept %s:\n%s", label, name, text)
				}
			}
			if !strings.Contains(text, "prod_caller") || !strings.Contains(text, "plain_caller") {
				t.Fatalf("%s neighbors --exclude-tests lost a caller:\n%s", label, text)
			}

			out, err := runCLIInRepo(t, repo, args("impact", "--symbol", "target", "--format", "json")...)
			if err != nil {
				t.Fatal(err)
			}
			var response impactResponse
			if err := json.Unmarshal([]byte(out), &response); err != nil {
				t.Fatal(err)
			}
			// Tests count test code, the helper included.
			if response.Callers.Tests != 3 || response.Callers.TestsDirect != 3 {
				t.Fatalf("%s impact tests=%d tests_direct=%d, want 3 and 3", label, response.Callers.Tests, response.Callers.TestsDirect)
			}
			seen := map[string]bool{}
			for _, entry := range response.Callers.Entries {
				name := entry.Endpoint.Name
				seen[name] = true
				if want := slices.Contains(testCode, name); entry.Endpoint.Test != want {
					t.Errorf("%s impact %s test = %v", label, name, entry.Endpoint.Test)
				}
				if want := name == "setup_helper"; entry.Endpoint.TestSupport != want {
					t.Errorf("%s impact %s test_support = %v", label, name, entry.Endpoint.TestSupport)
				}
			}
			for _, name := range append([]string{"prod_caller", "plain_caller"}, testCode...) {
				if !seen[name] {
					t.Errorf("%s impact lost %s: %#v", label, name, response.Callers.Entries)
				}
			}
			text, err = runCLIInRepo(t, repo, args("impact", "--symbol", "target", "--exclude-tests")...)
			if err != nil {
				t.Fatal(err)
			}
			for _, name := range testCode {
				if strings.Contains(text, name) {
					t.Fatalf("%s impact --exclude-tests kept %s:\n%s", label, name, text)
				}
			}
			if !strings.Contains(text, "prod_caller") || !strings.Contains(text, "plain_caller") {
				t.Fatalf("%s impact --exclude-tests lost a caller:\n%s", label, text)
			}
		}

		report := riskJSON(t, repo, "--profile", profile)
		if len(report.Entries) != 1 || report.Entries[0].Name != "target" {
			t.Fatalf("%s risk entries = %#v", profile, report.Entries)
		}
		evidence := report.Entries[0].Evidence
		callers := endpointNames(evidence.TopCallers)
		if !slices.Contains(callers, "prod_caller") || !slices.Contains(callers, "plain_caller") {
			t.Errorf("%s risk production callers = %q", profile, callers)
		}
		for _, name := range testCode {
			if slices.Contains(callers, name) {
				t.Errorf("%s risk counts %s as a production caller: %q", profile, name, callers)
			}
		}
		if got := endpointNames(evidence.TopTestCallers); !slices.Equal(got, []string{"file_test", "inline_test", "setup_helper"}) || evidence.TestCallers != 3 {
			t.Errorf("%s risk test callers = %q (%d)", profile, got, evidence.TestCallers)
		}
		if !slices.Equal(report.RecommendedTests, []string{"src/helpers_tests.rs", "src/lib.rs"}) {
			t.Errorf("%s risk recommended tests = %q", profile, report.RecommendedTests)
		}
	}
}
