package cli

import (
	"bytes"
	"encoding/json"
	"maps"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestClassifyEntityRisk(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name     string
		change   sem.EntityChange
		evidence riskEvidence
		want     riskLevel
	}{
		{"broad callers", sem.EntityChange{Type: "body_changed"}, riskEvidence{DirectCallers: 10}, riskHigh},
		{"signature moderate callers", sem.EntityChange{Type: "signature_changed"}, riskEvidence{DirectCallers: 5}, riskHigh},
		{"signature no snapshot match", sem.EntityChange{Type: "signature_changed"}, riskEvidence{}, riskMedium},
		{"ordinary caller", sem.EntityChange{Type: "body_changed"}, riskEvidence{DirectCallers: 1}, riskMedium},
		{"isolated addition", sem.EntityChange{Type: "added"}, riskEvidence{}, riskLow},
		{"addition with name-collision dependents only", sem.EntityChange{Type: "added", DependentsCount: 590}, riskEvidence{}, riskLow},
		{"addition with a resolved caller stays medium", sem.EntityChange{Type: "added", DependentsCount: 110}, riskEvidence{DirectCallers: 1}, riskMedium},
		{"addition with a type consumer", sem.EntityChange{Type: "added"}, riskEvidence{TypeConsumers: 1}, riskMedium},
		{"addition with many type consumers", sem.EntityChange{Type: "added"}, riskEvidence{TypeConsumers: 10}, riskHigh},
		{"body change without evidence", sem.EntityChange{Type: "body_changed"}, riskEvidence{}, riskLow},
		{"body change with unresolved dependents stays medium", sem.EntityChange{Type: "body_changed", DependentsCount: 72}, riskEvidence{}, riskMedium},
		{"removal with unresolved dependents stays medium", sem.EntityChange{Type: "removed", DependentsCount: 3}, riskEvidence{}, riskMedium},
		{"removal with no dependents at all stays medium", sem.EntityChange{Type: "removed"}, riskEvidence{}, riskMedium},
	}
	for _, testCase := range tests {
		t.Run(testCase.name, func(t *testing.T) {
			if got := classifyEntityRisk(testCase.change, testCase.evidence); got != testCase.want {
				t.Fatalf("classifyEntityRisk() = %s, want %s", got, testCase.want)
			}
		})
	}
}

func TestRiskInferenceForAddition(t *testing.T) {
	t.Parallel()
	change := sem.EntityChange{Type: "added", DependentsCount: 3}
	if got := riskInference(change, riskLow, riskEvidence{}); !strings.Contains(got, "3 short-name references") {
		t.Errorf("unresolved references must be identified as short-name matches: %s", got)
	}
	for _, count := range []int{0, 3} {
		change.DependentsCount = count
		if got := riskInference(change, riskMedium, riskEvidence{TypeConsumers: 1}); !strings.Contains(got, "1 type consumer") {
			t.Errorf("missing type consumer with %d short-name references: %s", count, got)
		}
	}
}

func TestCollectAffectedTestsUsesOnlyImpactRelationships(t *testing.T) {
	t.Parallel()
	impact := impactResponse{
		Callers: impactSection{Entries: []impactEntry{
			{Endpoint: neighborEndpoint{FilePath: "internal/service_test.go"}},
			{Endpoint: neighborEndpoint{FilePath: "internal/service.go"}},
		}},
		CoChanges: impactSection{Entries: []impactEntry{
			{Endpoint: neighborEndpoint{FilePath: "tests/test_api.py"}},
			{Endpoint: neighborEndpoint{FilePath: "docs/example.md"}},
		}},
		TypeConsumers: impactSection{Entries: []impactEntry{{Endpoint: neighborEndpoint{FilePath: "spec/not_used_test.go"}}}},
	}
	got := collectAffectedTests(impact)
	want := []string{"internal/service_test.go", "tests/test_api.py"}
	if strings.Join(got, "\n") != strings.Join(want, "\n") {
		t.Fatalf("affected tests = %#v, want %#v", got, want)
	}
}

func TestParseRiskFlags(t *testing.T) {
	t.Parallel()
	flags, err := parseRiskFlags([]string{"--base", "main", "--head", "HEAD", "--format", "json", "--max-entities", "3"})
	if err != nil {
		t.Fatal(err)
	}
	if flags.Base != "main" || flags.Head != "HEAD" || flags.Format != "json" || flags.MaxEntities != 3 {
		t.Fatalf("flags = %#v", flags)
	}
	for _, args := range [][]string{
		{"--checkpoint", "abc", "--base", "HEAD~1"},
		{"--max-entities", "0"},
		{"--format", "yaml"},
	} {
		if _, err := parseRiskFlags(args); err == nil {
			t.Fatalf("parseRiskFlags(%q) unexpectedly succeeded", args)
		}
	}
}

func TestWriteRiskJSONShape(t *testing.T) {
	t.Parallel()
	var out bytes.Buffer
	report := riskReport{FormatVersion: 1, OverallRisk: riskMedium, Entries: []riskEntry{}, RecommendedTests: []string{}}
	encoder := json.NewEncoder(&out)
	if err := encoder.Encode(report); err != nil {
		t.Fatal(err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(out.Bytes(), &decoded); err != nil {
		t.Fatal(err)
	}
	if decoded["overall_risk"] != "medium" || decoded["format_version"] != float64(1) {
		t.Fatalf("JSON report = %#v", decoded)
	}
}

func TestBuildRiskReportHandlesEmptyAndAmbiguousGraphResults(t *testing.T) {
	t.Parallel()
	empty := buildRiskReport(sem.Result{}, sem.ProviderSnapshot{}, riskFlags{MaxEntities: defaultRiskMaxEntities}, nil, true, "")
	if empty.EntitiesChanged != 0 || len(empty.Entries) != 0 || len(empty.Limitations) == 0 {
		t.Fatalf("empty report = %#v", empty)
	}

	diff := sem.Result{Files: []sem.FileChange{{Changes: []sem.EntityChange{{Name: "Handle", Kind: "function", Type: "body_changed"}}}}}
	snapshot := sem.ProviderSnapshot{Symbols: []sem.SymbolRecord{
		{ID: "one", Name: "Handle", QualifiedName: "one.Handle", Kind: "function", FilePath: "one.go", StartLine: 1},
		{ID: "two", Name: "Handle", QualifiedName: "two.Handle", Kind: "function", FilePath: "two.go", StartLine: 1},
	}}
	report := buildRiskReport(diff, snapshot, riskFlags{MaxEntities: defaultRiskMaxEntities}, nil, true, "")
	if len(report.Entries) != 1 || len(report.Entries[0].Limitations) == 0 || !strings.Contains(report.Entries[0].Limitations[0], "ambiguous") {
		t.Fatalf("ambiguous report = %#v", report)
	}
}

func TestBuildRiskReportOmitsMismatchedSnapshotEvidence(t *testing.T) {
	t.Parallel()
	diff := sem.Result{Files: []sem.FileChange{{Changes: []sem.EntityChange{{Name: "Target", Kind: "function", Type: "body_changed"}}}}}
	snapshot := sem.ProviderSnapshot{Symbols: []sem.SymbolRecord{
		{ID: "target", Name: "Target", Kind: "function", FilePath: "sample.go", StartLine: 1},
		{ID: "caller", Name: "Caller", Kind: "function", FilePath: "sample.go", StartLine: 3},
	}, Relations: []sem.RelationRecord{{Type: "CALLS", FromID: "caller", ToID: "target"}}}
	report := buildRiskReport(diff, snapshot, riskFlags{MaxEntities: defaultRiskMaxEntities}, nil, false, "graph evidence was omitted because the requested --head is not the current committed checkout")
	if len(report.Entries) != 1 || report.Entries[0].Evidence.DirectCallers != 0 {
		t.Fatalf("mismatched snapshot leaked graph evidence: %#v", report)
	}
	if !strings.Contains(strings.Join(report.Entries[0].Limitations, "\n"), "omitted") {
		t.Fatalf("entry does not explain omitted evidence: %#v", report.Entries[0])
	}
}

func TestRiskEvidenceMatchesHead(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "sample.go", "package sample\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	write(t, repo, "sample.go", "package sample\n\nfunc Current() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "current")

	snapshot := sem.ProviderSnapshot{Header: sem.SnapshotHeader{Tree: rev(t, repo, "HEAD^{tree}")}}
	if matched, limitation := riskEvidenceMatchesHead(t.Context(), repo, "HEAD", snapshot); !matched || limitation != "" {
		t.Fatalf("current head should match snapshot: matched=%t limitation=%q", matched, limitation)
	}
	if matched, limitation := riskEvidenceMatchesHead(t.Context(), repo, "HEAD~1", snapshot); matched || !strings.Contains(limitation, "omitted") {
		t.Fatalf("non-current head should omit evidence: matched=%t limitation=%q", matched, limitation)
	}
}

func TestWriteRiskTextIncludesWarnings(t *testing.T) {
	t.Parallel()
	var out bytes.Buffer
	report := riskReport{
		OverallRisk:      riskLow,
		Entries:          []riskEntry{},
		RecommendedTests: []string{},
		Warnings: []sem.ProviderWarning{{
			Code:                 "W_ANALYSIS_BUDGET_EXCEEDED",
			FilePath:             "large.go",
			EffectOnCompleteness: "partial",
			Detail:               "analysis stopped before this file",
		}},
	}
	if err := writeRiskText(&out, report); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"WARNINGS", "W_ANALYSIS_BUDGET_EXCEEDED", "large.go", "partial", "analysis stopped before this file"} {
		if !strings.Contains(out.String(), want) {
			t.Fatalf("text output missing %q:\n%s", want, out.String())
		}
	}
}

func TestRiskEndToEndReportsGraphEvidenceAndTests(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "sample.go", "package sample\n\nfunc Target(value string) string { return value }\n\nfunc Caller() string { return Target(\"ok\") }\n")
	write(t, repo, "sample_test.go", "package sample\n\nimport \"testing\"\n\nfunc TestCaller(t *testing.T) { if Caller() == \"\" { t.Fatal(\"empty\") } }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	write(t, repo, "sample.go", "package sample\n\nfunc Target(value string, prefix string) string { return prefix + value }\n\nfunc Caller() string { return Target(\"ok\", \"\") }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "signature change")

	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &stdout, Stderr: &stderr},
		[]string{"risk", "--base", "HEAD~1", "--head", "HEAD", "--format", "json"})
	if err != nil {
		t.Fatalf("risk: %v\nstderr: %s", err, stderr.String())
	}
	var report riskReport
	if err := json.Unmarshal(stdout.Bytes(), &report); err != nil {
		t.Fatalf("risk JSON: %v\n%s", err, stdout.String())
	}
	if report.EntitiesChanged == 0 || report.EntitiesAnalyzed == 0 {
		t.Fatalf("empty risk report: %#v", report)
	}
	var target *riskEntry
	for index := range report.Entries {
		if report.Entries[index].Name == "Target" {
			target = &report.Entries[index]
			break
		}
	}
	if target == nil || target.Evidence.DirectCallers == 0 {
		t.Fatalf("Target lacks graph caller evidence: %#v", report.Entries)
	}
	if !strings.Contains(strings.Join(report.RecommendedTests, "\n"), "sample_test.go") {
		t.Fatalf("recommended tests = %#v, want sample_test.go", report.RecommendedTests)
	}
}

// TestBuildRiskReportPreselectsBySeverityNotNameFrequency pins which entities the
// cap is allowed to spend the budget on.
//
// The per-entity impact evidence (DirectCallers, TypeConsumers) is the expensive
// step the cap exists to bound, so the preselection cannot use it. It used
// DependentsCount instead, which is sem's SHORT-NAME reference count
// (internal/sem/dependents.go: referenceName -> shortEntityName). A struct field
// named err keys the same bucket as every other err in the repository and scores
// in the hundreds; a distinctively named exported function with real callers
// scores low. So the cheap collision-prone signal decided who got measured by
// the accurate one, and the entities the report exists for were cut first.
func TestBuildRiskReportPreselectsBySeverityNotNameFrequency(t *testing.T) {
	t.Parallel()
	diff := sem.Result{Files: []sem.FileChange{{Path: "api/handler.go", Changes: []sem.EntityChange{
		{Name: "Server.err", Kind: "field", Type: "body_changed", DependentsCount: 412},
		{Name: "Client.err", Kind: "field", Type: "body_changed", DependentsCount: 383},
		{Name: "Conn.n", Kind: "field", Type: "body_changed", DependentsCount: 290},
		{Name: "AuthenticateRequest", Kind: "function", Type: "signature_changed", DependentsCount: 0},
		{Name: "RevokeSessionToken", Kind: "function", Type: "removed", DependentsCount: 0},
	}}}}
	report := buildRiskReport(diff, sem.ProviderSnapshot{}, riskFlags{MaxEntities: 2}, nil, true, "")
	if report.EntitiesAnalyzed != 2 {
		t.Fatalf("analyzed %d entities, want the cap of 2", report.EntitiesAnalyzed)
	}
	kept := []string{}
	for _, entry := range report.Entries {
		kept = append(kept, entry.Name)
	}
	if want := []string{"RevokeSessionToken", "AuthenticateRequest"}; !slices.Equal(kept, want) {
		t.Errorf("the cap kept %q, want %q: a short-name reference count decided which entities got measured", kept, want)
	}
}

// TestBuildRiskReportBreaksSeverityTiesByDependentCount keeps the demoted signal
// doing the job it is still good for. Within ONE severity band the short-name
// count is the best cheap evidence available, and it must still order: of two
// removals, the one the diff recorded more dependents for is measured first.
// Without this the tiebreak could be deleted with every other test still green.
func TestBuildRiskReportBreaksSeverityTiesByDependentCount(t *testing.T) {
	t.Parallel()
	diff := sem.Result{Files: []sem.FileChange{{Path: "api/handler.go", Changes: []sem.EntityChange{
		{Name: "RarelyUsedHelper", Kind: "function", Type: "removed", DependentsCount: 1},
		{Name: "WidelyUsedHelper", Kind: "function", Type: "removed", DependentsCount: 9},
	}}}}
	report := buildRiskReport(diff, sem.ProviderSnapshot{}, riskFlags{MaxEntities: 1}, nil, true, "")
	if len(report.Entries) != 1 {
		t.Fatalf("kept %d entries, want the cap of 1", len(report.Entries))
	}
	if got := report.Entries[0].Name; got != "WidelyUsedHelper" {
		t.Errorf("kept %q, want WidelyUsedHelper: the dependent count no longer orders within a severity band", got)
	}
}

// A generated-file warning labels that file's entries and is not repeated in
// the WARNINGS block; a decoration change ranks with body changes.
func TestRiskLabelsGeneratedFilesAndRanksDecorationChanges(t *testing.T) {
	t.Parallel()
	diff := sem.Result{
		Files: []sem.FileChange{
			{Path: "gen.pb.go", Changes: []sem.EntityChange{{Name: "Decode", Kind: "function", Type: "body_changed"}}},
			{Path: "lib.go", Changes: []sem.EntityChange{
				{Name: "Added", Kind: "function", Type: "added"},
				{Name: "Tagged", Kind: "function", Type: "decoration_changed"},
			}},
		},
		Warnings: []sem.ProviderWarning{{Code: sem.GeneratedFileCode, Severity: "info", FilePath: "gen.pb.go", EffectOnCompleteness: "none"}},
	}
	report := buildRiskReport(diff, sem.ProviderSnapshot{}, riskFlags{MaxEntities: 2}, nil, true, "")
	got := map[string]bool{}
	for _, entry := range report.Entries {
		got[entry.Name] = entry.Generated
	}
	if want := map[string]bool{"Decode": true, "Tagged": false}; !maps.Equal(got, want) {
		t.Fatalf("entries (name -> generated) = %v, want %v: decoration_changed must outrank an addition", got, want)
	}
	var out bytes.Buffer
	if err := writeRiskText(&out, report); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "(function, generated)") {
		t.Fatalf("text output does not label the generated entry:\n%s", out.String())
	}
	if strings.Contains(out.String(), "WARNINGS") || strings.Contains(out.String(), sem.GeneratedFileCode) {
		t.Fatalf("generated-file warning repeated in the WARNINGS block:\n%s", out.String())
	}
}
