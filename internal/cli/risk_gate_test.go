package cli

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"testing"
)

func TestParseRiskFlagsGate(t *testing.T) {
	flags, err := parseRiskFlags(nil)
	if err != nil {
		t.Fatal(err)
	}
	if flags.FailOn != "" || flags.MaxDependents != -1 {
		t.Fatalf("defaults: fail-on %q, max-dependents %d; want no gate", flags.FailOn, flags.MaxDependents)
	}
	flags, err = parseRiskFlags([]string{"--fail-on", "medium", "--max-dependents", "0", "--format", "markdown"})
	if err != nil {
		t.Fatal(err)
	}
	if flags.FailOn != riskMedium || flags.MaxDependents != 0 || flags.Format != "markdown" {
		t.Fatalf("parsed %+v", flags)
	}
	for _, args := range [][]string{
		{"--fail-on", "critical"},
		{"--fail-on", "not_assessed"},
		{"--fail-on", "HIGH"},
		{"--fail-on"},
		{"--max-dependents", "-1"},
		{"--max-dependents", "many"},
		{"--max-dependents"},
		{"--format", "md"},
	} {
		if _, err := parseRiskFlags(args); err == nil {
			t.Errorf("parseRiskFlags(%q) accepted an invalid value", args)
		}
	}
}

// riskGateCallers returns a file of n production functions that each call
// Target, kept apart from Target's own file so a change to Target is the only
// changed entity.
func riskGateCallers(n int) string {
	var b strings.Builder
	b.WriteString("package main\n")
	for i := range n {
		fmt.Fprintf(&b, "\nfunc Use%d() int { return Target(1) }\n", i)
	}
	return b.String()
}

// riskGateRun runs risk as JSON and returns the decoded report, the raw
// stdout and the command's error.
func riskGateRun(t *testing.T, repo string, args ...string) (riskReport, string, error) {
	t.Helper()
	out, err := runCLIInRepo(t, repo, append([]string{"risk", "--format", "json"}, args...)...)
	var report riskReport
	if jsonErr := json.Unmarshal([]byte(out), &report); jsonErr != nil {
		t.Fatalf("risk %v printed no report (err %v): %v\n%s", args, err, jsonErr, out)
	}
	return report, out, err
}

func wantExitThreshold(t *testing.T, err error) {
	t.Helper()
	var result *ResultError
	if !errors.As(err, &result) || ExitCode(err) != ExitThreshold {
		t.Fatalf("err = %v (exit %d), want exit %d", err, ExitCode(err), ExitThreshold)
	}
	if !strings.HasPrefix(result.Reason, "risk: gate failed: ") {
		t.Fatalf("reason = %q", result.Reason)
	}
}

// A signature change of a function with six production callers is HIGH:
// --fail-on high and --fail-on medium fail it with exit 5 after the whole
// report, and the report records why. Without a gate flag the same change
// still exits 0 and the JSON has no gate, as before.
func TestRiskFailOnFailsAboveThresholdAndWritesTheReport(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"target.go": "package main\n\nfunc Target(a int) int { return a }\n",
		"use.go":    riskGateCallers(6),
	})
	commitRiskScopeChange(t, repo, map[string]string{"target.go": "package main\n\nfunc Target(a, b int) int { return a + b }\n"})

	for _, level := range []string{"high", "medium", "low"} {
		report, _, err := riskGateRun(t, repo, "--fail-on", level)
		wantExitThreshold(t, err)
		if report.OverallRisk != riskHigh {
			t.Fatalf("overall = %q, want high", report.OverallRisk)
		}
		if report.Gate == nil || !report.Gate.Failed || len(report.Gate.Reasons) != 1 || !strings.Contains(report.Gate.Reasons[0], "--fail-on "+level) {
			t.Fatalf("--fail-on %s gate = %+v", level, report.Gate)
		}
	}

	report, out, err := riskGateRun(t, repo)
	if err != nil {
		t.Fatalf("risk without a gate failed: %v", err)
	}
	if report.Gate != nil || strings.Contains(out, `"gate"`) {
		t.Fatalf("risk without a gate printed one:\n%s", out)
	}
}

// Control: a body change of a function nothing calls is LOW and passes
// --fail-on medium; it meets --fail-on low.
func TestRiskFailOnPassesBelowThreshold(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"target.go": "package main\n\nfunc Target(a int) int { return a }\n",
		"use.go":    riskGateCallers(6),
		"lonely.go": "package main\n\nfunc Lonely() int { return 1 }\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{"lonely.go": "package main\n\nfunc Lonely() int { return 2 }\n"})

	report, _, err := riskGateRun(t, repo, "--fail-on", "medium")
	if err != nil {
		t.Fatalf("a LOW change failed --fail-on medium: %v", err)
	}
	if report.OverallRisk != riskLow || report.Gate == nil || report.Gate.Failed || len(report.Gate.Reasons) != 0 || report.Gate.FailOn != riskMedium {
		t.Fatalf("overall %q, gate %+v", report.OverallRisk, report.Gate)
	}
	_, _, err = riskGateRun(t, repo, "--fail-on", "low")
	wantExitThreshold(t, err)
}

// --max-dependents counts the graph's production callers, compares with >,
// and ignores callers that are tests.
func TestRiskMaxDependentsCountsProductionGraphCallers(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"target.go":      "package main\n\nfunc Target(a int) int { return a }\n",
		"use.go":         riskGateCallers(3),
		"target_test.go": "package main\n\nimport \"testing\"\n\nfunc TestA(t *testing.T) { Target(1) }\n\nfunc TestB(t *testing.T) { Target(2) }\n\nfunc TestC(t *testing.T) { Target(3) }\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{"target.go": "package main\n\nfunc Target(a int) int { return a + 1 }\n"})

	report, _, err := riskGateRun(t, repo, "--max-dependents", "2")
	wantExitThreshold(t, err)
	if len(report.Entries) != 1 || !report.Entries[0].GraphResolved || report.Entries[0].Evidence.DirectCallers != 3 || report.Entries[0].Evidence.TestCallers == 0 {
		t.Fatalf("entries = %+v", report.Entries)
	}
	if reason := report.Gate.Reasons[0]; !strings.Contains(reason, "Target (target.go:3) has 3 graph dependents") || !strings.Contains(reason, "--max-dependents 2") {
		t.Fatalf("reason = %q", reason)
	}
	// Three production callers do not exceed 3, although three tests also call it.
	report, _, err = riskGateRun(t, repo, "--max-dependents", "3")
	if err != nil || report.Gate == nil || report.Gate.Failed || report.Gate.MaxDependents == nil || *report.Gate.MaxDependents != 3 {
		t.Fatalf("--max-dependents 3: err %v, gate %+v", err, report.Gate)
	}
}

// An entity the graph does not resolve (a removal is absent from the head
// snapshot) has no dependent count: --max-dependents makes no claim about it
// and says so, rather than counting it as zero.
func TestRiskMaxDependentsNamesUnresolvedEntities(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"target.go": "package main\n\nfunc Target(a int) int { return a }\n\nfunc Gone() int { return 1 }\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{"target.go": "package main\n\nfunc Target(a int) int { return a }\n"})

	report, _, err := riskGateRun(t, repo, "--max-dependents", "0")
	if err != nil {
		t.Fatalf("unresolved entity failed the gate: %v", err)
	}
	if report.Gate == nil || report.Gate.Failed || len(report.Gate.Notes) != 1 || !strings.Contains(report.Gate.Notes[0], "could not count its dependents") {
		t.Fatalf("gate = %+v", report.Gate)
	}
	out, _ := runCLIInRepo(t, repo, "risk", "--format", "json")
	if !strings.Contains(out, `"graph_resolved":false`) {
		t.Fatalf("JSON does not mark the unresolved entity:\n%s", out)
	}
}

// A change with nothing to judge is NOT ASSESSED, which never meets
// --fail-on, not even low; the gate says it was not applied.
func TestRiskFailOnDoesNotApplyToNotAssessed(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"main.go": riskScopeGo, "style.css": ".a { color: red; }\n"})
	commitRiskScopeChange(t, repo, map[string]string{"style.css": ".a { color: blue; }\n"})

	report, _, err := riskGateRun(t, repo, "--fail-on", "low")
	if err != nil {
		t.Fatalf("NOT ASSESSED failed the gate: %v", err)
	}
	if report.OverallRisk != riskNotAssessed || report.Gate == nil || report.Gate.Failed || len(report.Gate.Notes) == 0 || !strings.Contains(report.Gate.Notes[0], "not assessed") {
		t.Fatalf("overall %q, gate %+v", report.OverallRisk, report.Gate)
	}
}

// Entities left out by --max-entities are not judged; the gate says how many
// it judged.
func TestRiskGateNotesEntitiesBeyondTheCap(t *testing.T) {
	report := riskReport{OverallRisk: riskLow, EntitiesChanged: 3, EntitiesSkipped: 2, Entries: []riskEntry{{Name: "A", Level: riskLow}}}
	if err := applyRiskGate(&report, riskFlags{FailOn: riskHigh, MaxDependents: -1}); err != nil {
		t.Fatal(err)
	}
	if report.Gate == nil || len(report.Gate.Notes) != 1 || report.Gate.Notes[0] != "the gate judged 1 of 3 changed entities; raise --max-entities to judge the rest" {
		t.Fatalf("gate = %+v", report.Gate)
	}
	plain := riskReport{OverallRisk: riskHigh}
	if err := applyRiskGate(&plain, riskFlags{MaxDependents: -1}); err != nil || plain.Gate != nil {
		t.Fatalf("no gate flags: err %v, gate %+v", err, plain.Gate)
	}
}

// The text report prints the verdict and reasons near the top.
func TestRiskTextPrintsTheGate(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"target.go": "package main\n\nfunc Target(a int) int { return a }\n",
		"use.go":    riskGateCallers(6),
	})
	commitRiskScopeChange(t, repo, map[string]string{"target.go": "package main\n\nfunc Target(a, b int) int { return a + b }\n"})
	out, err := runCLIInRepo(t, repo, "risk", "--fail-on", "high", "--max-dependents", "10")
	wantExitThreshold(t, err)
	if !strings.Contains(out, "GATE: FAILED (--fail-on high, --max-dependents 10)\n  - overall risk HIGH is at or above --fail-on high\n") {
		t.Fatalf("text report:\n%s", out)
	}
}

// Types an entity uses are not its dependents: an uncalled F(x T) T passes
// --max-dependents 0. Control: a type that other code uses as a parameter has
// incoming type consumers and fails it.
func TestRiskMaxDependentsCountsOnlyIncomingTypeConsumers(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"t.go": "package main\n\ntype T int\n\nfunc F(x T) T { return x }\n",
		"g.go": "package main\n\nfunc G(x T) int { return int(x) }\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{"t.go": "package main\n\ntype T int\n\nfunc F(x T) T { return x + 1 }\n"})
	report, _, err := riskGateRun(t, repo, "--max-dependents", "0")
	if err != nil {
		t.Fatalf("an uncalled function failed --max-dependents 0 for the types it uses: %v\n%+v", err, report.Gate)
	}
	if len(report.Entries) != 1 || report.Entries[0].Name != "F" || !report.Entries[0].GraphResolved || report.Entries[0].Evidence.IncomingTypeConsumers != 0 || report.Entries[0].Evidence.TypeConsumers == 0 {
		t.Fatalf("entries = %+v", report.Entries)
	}

	// Re-declaring T changes T itself. F and G use it: two consumers,
	// although F has three type relations to it.
	commitRiskScopeChange(t, repo, map[string]string{"t.go": "package main\n\ntype T int64\n\nfunc F(x T) T { return x + 1 }\n"})
	report, _, err = riskGateRun(t, repo, "--max-dependents", "1")
	wantExitThreshold(t, err)
	if len(report.Entries) != 1 || report.Entries[0].Name != "T" || report.Entries[0].Evidence.IncomingTypeConsumers != 2 {
		t.Fatalf("entries = %+v", report.Entries)
	}
	if _, _, err := riskGateRun(t, repo, "--max-dependents", "2"); err != nil {
		t.Fatalf("two consumers exceeded --max-dependents 2: %v", err)
	}
}

// A helper inside a Rust #[cfg(test)] module that returns the changed type is
// test support by scope, not a production consumer, although its path is
// src/lib.rs. Control: a production function returning the type counts.
func TestRiskMaxDependentsIgnoresRustTestScopedTypeConsumers(t *testing.T) {
	const testOnly = `pub struct Widget(pub i32);

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Widget {
        Widget(1)
    }

    #[test]
    fn widget_test() {
        assert_eq!(fixture().0, 1);
    }
}
`
	cargo := "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"
	repo := newRiskScopeRepo(t, map[string]string{"Cargo.toml": cargo, "src/lib.rs": testOnly})
	commitRiskScopeChange(t, repo, map[string]string{"src/lib.rs": strings.Replace(testOnly, "pub struct Widget(pub i32);", "pub struct Widget(pub i64);", 1)})
	report, _, err := riskGateRun(t, repo, "--max-dependents", "0")
	if err != nil {
		t.Fatalf("a #[cfg(test)] helper counted as a production type consumer: %v\n%+v", err, report.Entries)
	}
	if len(report.Entries) != 1 || report.Entries[0].Name != "Widget" || !report.Entries[0].GraphResolved || report.Entries[0].Evidence.IncomingTypeConsumers != 0 {
		t.Fatalf("entries = %+v", report.Entries)
	}

	withProduction := strings.Replace(testOnly, "pub struct Widget(pub i32);\n", "pub struct Widget(pub i32);\n\npub fn build() -> Widget {\n    Widget(2)\n}\n", 1)
	repo = newRiskScopeRepo(t, map[string]string{"Cargo.toml": cargo, "src/lib.rs": withProduction})
	commitRiskScopeChange(t, repo, map[string]string{"src/lib.rs": strings.Replace(withProduction, "pub struct Widget(pub i32);", "pub struct Widget(pub i64);", 1)})
	report, _, err = riskGateRun(t, repo, "--max-dependents", "0")
	wantExitThreshold(t, err)
	var widget *riskEntry
	for i := range report.Entries {
		if report.Entries[i].Name == "Widget" {
			widget = &report.Entries[i]
		}
	}
	if widget == nil || widget.Evidence.IncomingTypeConsumers != 1 || !strings.Contains(report.Gate.Reasons[0], "used as a type by 1 symbol") {
		t.Fatalf("entries = %+v, gate = %+v", report.Entries, report.Gate)
	}
}
