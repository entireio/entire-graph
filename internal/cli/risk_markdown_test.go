package cli

import (
	"bytes"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestMdCodeEscapesFencesAndPipes(t *testing.T) {
	for input, want := range map[string]string{
		"Target":     "`Target`",
		"a|b":        "`a|b`",
		"x`y":        "``x`y``",
		"`edge":      "`` `edge ``",
		"":           "` `",
		"@octocat":   "`@octocat`",
		"line\nnext": "`line\\x0anext`",
	} {
		if got := mdCode(input); got != want {
			t.Errorf("mdCode(%q) = %q, want %q", input, got, want)
		}
	}
}

func TestMdCellEscapesPipes(t *testing.T) {
	if got := mdCell("a|b`c"); got != "``a\\|b`c``" {
		t.Errorf("mdCell = %q", got)
	}
}

func TestMdTextNeutralisesMarkdownHTMLAndMentions(t *testing.T) {
	got := mdText("<script>alert(1)</script> **x** [l](http://e.invalid) @octocat #1 a|b")
	for _, bad := range []string{"<script", "**", "](", "@octocat", "a|b"} {
		if strings.Contains(got, bad) {
			t.Errorf("mdText left %q in %q", bad, got)
		}
	}
	if !strings.Contains(got, "&lt;script&gt;") || !strings.Contains(got, "@\u200bocto") {
		t.Errorf("mdText = %q", got)
	}
	if got := mdHTML(`<b>"x"</b> @y`); got != "&lt;b&gt;&quot;x&quot;&lt;/b&gt; @\u200by" {
		t.Errorf("mdHTML = %q", got)
	}
}

func TestRiskMarkdownRendersGateTableAndEscapedValues(t *testing.T) {
	limit := 3
	report := riskReport{
		OverallRisk: riskHigh, EntitiesChanged: 2, EntitiesAnalyzed: 2, Base: "abc", Head: "def",
		Gate: &riskGate{FailOn: riskHigh, MaxDependents: &limit, Failed: true, Reasons: []string{"overall risk HIGH is at or above --fail-on high"}},
		Entries: []riskEntry{
			{Name: "Pipe|Name<b>", Kind: "function", ChangeType: "signature_changed", FilePath: "a.go", StartLine: 3, Level: riskHigh, GraphResolved: true,
				Evidence:  riskEvidence{DirectCallers: 7, TypeConsumers: 1, IncomingTypeConsumers: 1, TestCallers: 2, TopCallers: []neighborEndpoint{{Name: "Use0", FilePath: "use.go", StartLine: 3}}},
				Inference: "signature_changed change with 7 direct graph callers → HIGH risk."},
			{Name: "Gone", Kind: "function", ChangeType: "removed", FilePath: "b.go", StartLine: 9, Level: riskMedium, Limitations: []string{"changed symbol is absent"}},
		},
		RecommendedTests: []string{"a_test.go"},
	}
	var out bytes.Buffer
	if err := writeRiskMarkdown(&out, report); err != nil {
		t.Fatal(err)
	}
	md := out.String()
	for _, want := range []string{
		"## 🔴 Change risk: HIGH\n",
		"❌ **Gate failed** (`--fail-on high`, `--max-dependents 3`)\n",
		"| 🔴 HIGH | `Pipe\\|Name<b>` | `signature_changed` | `a.go:3` | 7 | 1 | 2 |\n",
		"| 🟡 MEDIUM | `Gone` | `removed` | `b.go:9` | — | — | — |\n",
		"<summary>🔴 Pipe|Name&lt;b&gt; [signature_changed]</summary>",
		"- `use.go:3` `Use0`\n",
		"### Recommended tests (1)\n",
		"Base `abc`, head `def`.",
		"— means the graph did not resolve",
		"| Direct callers | Used as a type by | Test callers |",
		"Graph evidence: 7 direct callers; used as a type by 1 symbol; 1 type relation in both directions, which the inference counts as type consumers.",
	} {
		if !strings.Contains(md, want) {
			t.Errorf("markdown lacks %q:\n%s", want, md)
		}
	}
	if strings.Count(md, "<details>") != strings.Count(md, "</details>") {
		t.Errorf("unbalanced <details>:\n%s", md)
	}
}

// A huge changeset stays under the comment limit, is cut at a section
// boundary (no open <details>), and keeps the closing footer.
func TestRiskMarkdownStaysUnderTheCommentLimit(t *testing.T) {
	long := strings.Repeat("N", 5000)
	report := riskReport{OverallRisk: riskMedium, EntitiesChanged: 400, EntitiesAnalyzed: 400}
	for range 400 {
		var callers []neighborEndpoint
		for range 30 {
			callers = append(callers, neighborEndpoint{Name: long, FilePath: long, StartLine: 1})
		}
		report.Entries = append(report.Entries, riskEntry{Name: long, ChangeType: "body_changed", FilePath: long, StartLine: 1, Level: riskMedium, GraphResolved: true,
			Evidence: riskEvidence{DirectCallers: 30, TopCallers: callers}, Inference: long, Limitations: []string{long, long}})
		report.RecommendedTests = append(report.RecommendedTests, long)
	}
	var out bytes.Buffer
	if err := writeRiskMarkdown(&out, report); err != nil {
		t.Fatal(err)
	}
	md := out.String()
	if len(md) > riskMarkdownMaxBytes {
		t.Fatalf("markdown is %d bytes, over %d", len(md), riskMarkdownMaxBytes)
	}
	if strings.Count(md, "<details>") != strings.Count(md, "</details>") {
		t.Fatal("truncation left an open <details>")
	}
	if !strings.Contains(md, "_Summary truncated: ") || !strings.HasSuffix(md, "inference from them.</sub>\n") {
		t.Fatalf("truncation note or footer missing; tail:\n%s", md[max(0, len(md)-400):])
	}
	if strings.Contains(md, strings.Repeat("N", riskMarkdownTextRunes+1)) {
		t.Fatal("a value was not capped")
	}
	if !strings.Contains(md, "`"+strings.Repeat("N", riskMarkdownValueRunes)+"…`") {
		t.Fatal("a name was not capped at riskMarkdownValueRunes")
	}
}

// End to end: the markdown format reports the gate, the entity row and exits 5.
func TestRiskMarkdownFormatEndToEnd(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"target.go": "package main\n\nfunc Target(a int) int { return a }\n",
		"use.go":    riskGateCallers(6),
	})
	commitRiskScopeChange(t, repo, map[string]string{"target.go": "package main\n\nfunc Target(a, b int) int { return a + b }\n"})
	out, err := runCLIInRepo(t, repo, "risk", "--format", "markdown", "--fail-on", "high")
	wantExitThreshold(t, err)
	for _, want := range []string{"## 🔴 Change risk: HIGH\n", "❌ **Gate failed**", "| 🔴 HIGH | `Target` | `signature_changed` | `target.go:3` | 6 | 0 | 0 |\n"} {
		if !strings.Contains(out, want) {
			t.Errorf("markdown lacks %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "— means") {
		t.Errorf("the legend for unresolved rows is printed with every row resolved:\n%s", out)
	}
}

// A backslash before a pipe must not end the table cell: such a value is
// written as escaped prose, where \\ and \| are both escapes.
func TestMdCellKeepsABackslashPipeInsideTheCell(t *testing.T) {
	if got := mdCell(`a\|b`); got != `a\\\|b` {
		t.Errorf("mdCell = %q", got)
	}
}

// Many gate reasons are capped, so the verdict line always fits, and the
// partial failures are listed with their codes, like the text report.
func TestRiskMarkdownCapsReasonsAndListsPartialFailures(t *testing.T) {
	gate := &riskGate{Failed: true}
	for i := range 500 {
		gate.Reasons = append(gate.Reasons, strings.Repeat("r", 900)+string(rune('a'+i%26)))
	}
	report := riskReport{OverallRisk: riskHigh, Gate: gate, PartialFailureScope: "repository", PartialFailuresOmitted: 3,
		PartialFailures: []sem.PartialFailure{{Code: "E_PARSE", FilePath: "bad.go", Detail: "syntax error"}}}
	var out bytes.Buffer
	if err := writeRiskMarkdown(&out, report); err != nil {
		t.Fatal(err)
	}
	md := out.String()
	for _, want := range []string{"❌ **Gate failed**", "- … and 480 more reasons\n", "partial failure `E_PARSE` `bad.go`: syntax error", "and 3 more files the graph could not fully read", "None of these files can hold a caller"} {
		if !strings.Contains(md, want) {
			t.Errorf("markdown lacks %q", want)
		}
	}
	if strings.Contains(md, "_Summary truncated") {
		t.Error("the capped gate still overflowed the summary")
	}
}
