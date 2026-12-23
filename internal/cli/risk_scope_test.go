package cli

import (
	"bytes"
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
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
	repo := t.TempDir()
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

func TestParseRiskFlagsRange(t *testing.T) {
	flags, err := parseRiskFlags([]string{"main..topic"})
	if err != nil || flags.Base != "main" || flags.Head != "topic" {
		t.Fatalf("flags = %#v, err = %v", flags, err)
	}
	for _, args := range [][]string{
		{"main...topic"},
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
