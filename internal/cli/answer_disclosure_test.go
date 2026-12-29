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

func runAnswerCLI(t *testing.T, repo string, args ...string) string {
	t.Helper()
	return runAnswerCLIWithExit(t, repo, 0, args...)
}

// Misses have a typed exit status and must still produce an answer.
func runAnswerCLIWithExit(t *testing.T, repo string, want int, args ...string) string {
	t.Helper()
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{
		Version: "test",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
		Stdin:   strings.NewReader(""),
		Stdout:  &stdout,
		Stderr:  &stderr,
	}, args)
	if code := ExitCode(err); code != want || len(bytes.TrimSpace(stdout.Bytes())) == 0 {
		t.Fatalf("%v: exit %d, want %d with an answer (stdout %d bytes): %v\n%s", args, code, want, stdout.Len(), err, stderr.String())
	}
	return stdout.String()
}

func decodeAnswer(t *testing.T, out string, into any) {
	t.Helper()
	if err := json.Unmarshal([]byte(strings.TrimSpace(out)), into); err != nil {
		t.Fatalf("decode: %v\n%s", err, out)
	}
}

// A lookup miss names the file that could hold the name, whichever way the
// graph lost it: too large, minified, excluded by the repository's own ignore
// rules, or (the control from #3466) a vendored directory.
func TestLookupMissNamesFailedSkippedAndIgnoredFiles(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod":         "module example.com/miss\n\ngo 1.22\n",
		"a.go":           "package miss\n\nfunc Use() int { return 1 }\n",
		".graphignore":   "ignored/\n",
		"ignored/hid.go": "package ignored\n\nfunc HiddenFn() int { return 1 }\n",
		"vendor/x/v.go":  "package x\n\nfunc VendFn() int { return 1 }\n",
		"big.go":         "package miss\n\nfunc BigFn() int { return 1 }\n" + strings.Repeat("// padding to pass the parser's input limit\n", 110000),
		"min.js":         "function MinFn(){return 1};" + strings.Repeat("var a=1;", 20000),
	})
	cases := []struct{ name, path, reason string }{
		{"HiddenFn", "ignored/hid.go", sem.MentionRepoIgnored},
		{"BigFn", "big.go", sem.SkipSize},
		{"MinFn", "min.js", sem.SkipMinified},
		{"VendFn", "vendor/x/v.go", sem.SkipBuiltinDirectoryRule},
	}
	for _, tc := range cases {
		for _, args := range [][]string{
			{"def", "--head", tc.name},
			{"neighbors", "--head", "--format", "agent", "--symbol", tc.name},
			{"impact", "--head", "--symbol", tc.name},
		} {
			t.Run(tc.name+"/"+args[0], func(t *testing.T) {
				out := runAnswerCLIWithExit(t, repo, ExitNoMatch, args...)
				if !strings.Contains(out, "  "+tc.path+" ("+tc.reason) {
					t.Fatalf("miss does not name %s (%s):\n%s", tc.path, tc.reason, out)
				}
			})
		}
		t.Run(tc.name+"/json", func(t *testing.T) {
			var payload struct {
				SkippedMentions []sem.SkippedPath `json:"skipped_mentions"`
			}
			decodeAnswer(t, runAnswerCLIWithExit(t, repo, ExitNoMatch, "impact", "--head", "--format", "json", "--symbol", tc.name), &payload)
			if len(payload.SkippedMentions) != 1 || payload.SkippedMentions[0].Path != tc.path || payload.SkippedMentions[0].Reason != tc.reason {
				t.Fatalf("impact JSON skipped_mentions = %+v, want %s (%s)", payload.SkippedMentions, tc.path, tc.reason)
			}
		})
	}
	// A name in no file draws no list.
	if out := runAnswerCLIWithExit(t, repo, ExitNoMatch, "def", "--head", "Nowhere"); !strings.Contains(out, "No symbols matched") || !strings.Contains(out, "Nowhere") || strings.Contains(out, "appears in") {
		t.Fatalf("expected a miss with no mentions:\n%s", out)
	}
}

// A query that finds nothing names the ignored file that holds the name, in
// addition to search's own disclosure of what the ignore rules removed.
func TestQueryMissNamesTheIgnoredFile(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"a.go":           "package p\n",
		".graphignore":   "ignored/\n",
		"ignored/hid.go": "package ignored\n\nfunc HiddenWidget() int { return 1 }\n",
	})
	for _, format := range []string{"agent", "text"} {
		out := runAnswerCLIWithExit(t, repo, ExitNoMatch, "query", "--head", "--format", format, "--query", "HiddenWidget")
		if !strings.Contains(out, "  ignored/hid.go ("+sem.MentionRepoIgnored+": excluded by .graphignore rule ignored)") {
			t.Fatalf("%s query miss does not name the ignored file:\n%s", format, out)
		}
	}
}

func TestGraphParseLimitMissHints(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"a.go":           "package p\n",
		"over.go":        "package p\nfunc BeyondLimit() {}\n" + strings.Repeat(" ", 64),
		".graphignore":   "ignored/\n",
		"ignored/hid.go": "package p\nfunc HiddenMarker() {}\n" + strings.Repeat(" ", 64),
	})
	t.Setenv("ENTIRE_GRAPH_MAX_PARSE_BYTES", "64")
	for _, cmd := range []string{"def", "neighbors", "impact"} {
		out := runAnswerCLIWithExit(t, repo, ExitNoMatch, cmd, "--head", "--format", "json", "--symbol", "BeyondLimit")
		var miss struct {
			Mentions []sem.SkippedPath `json:"skipped_mentions"`
		}
		decodeAnswer(t, out, &miss)
		if len(miss.Mentions) != 1 || miss.Mentions[0].Path != "over.go" || miss.Mentions[0].Reason != sem.SkipSize {
			t.Fatalf("%s capped miss: %v", cmd, miss.Mentions)
		}
	}
	out := runAnswerCLIWithExit(t, repo, ExitNoMatch, "query", "--head", "--format", "text", "--query", "HiddenMarker")
	if !strings.Contains(out, "ignored/hid.go ("+sem.MentionRepoIgnored) {
		t.Fatalf("missing ignored file: %s", out)
	}
	t.Setenv("ENTIRE_GRAPH_MAX_PARSE_BYTES", "128")
	var found defResponse
	decodeAnswer(t, runAnswerCLI(t, repo, "def", "--head", "--format", "json", "BeyondLimit"), &found)
	if found.DeclarationTotal != 1 || len(found.SkippedMentions) != 0 {
		t.Fatalf("raised cap: %+v", found)
	}
}

// More matching files than the list holds are counted, not dropped silently.
func TestLookupMissCountsMentionsPastTheList(t *testing.T) {
	files := map[string]string{"go.mod": "module example.com/miss\n\ngo 1.22\n", "a.go": "package miss\n"}
	for i := range 7 {
		files[fmt.Sprintf("vendor/m%d/v.go", i)] = "package v\n\nfunc Spread() int { return 1 }\n"
	}
	repo := newRiskScopeRepo(t, files)
	out := runAnswerCLIWithExit(t, repo, ExitNoMatch, "def", "--head", "Spread")
	if !strings.Contains(out, `"Spread" appears in 7 file(s)`) || !strings.Contains(out, "... and 2 more not listed") {
		t.Fatalf("mention count missing:\n%s", out)
	}
	var payload struct {
		SkippedMentions      []sem.SkippedPath `json:"skipped_mentions"`
		SkippedMentionsTotal int               `json:"skipped_mentions_total"`
	}
	decodeAnswer(t, runAnswerCLIWithExit(t, repo, ExitNoMatch, "def", "--head", "--format", "json", "Spread"), &payload)
	if len(payload.SkippedMentions) != 5 || payload.SkippedMentionsTotal != 7 {
		t.Fatalf("JSON mentions = %d of %d, want 5 of 7", len(payload.SkippedMentions), payload.SkippedMentionsTotal)
	}
}

// Every further call site of an edge is listed by line, not only counted.
func TestCallSitesListEveryLine(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod": "module example.com/calls\n\ngo 1.22\n",
		"a.go": "package calls\n\nfunc Callee() int { return 1 }\n\nfunc Caller() int {\n\tx := Callee()\n" +
			"\tif x > 0 {\n\t\tx += Callee()\n\t}\n\treturn x + Callee()\n}\n",
	})
	var payload struct {
		Matches []neighborFocus `json:"matches"`
	}
	decodeAnswer(t, runAnswerCLI(t, repo, "neighbors", "--head", "--format", "json", "--symbol", "Callee", "--direction", "in"), &payload)
	site := payload.Matches[0].Incoming[0].CallSite
	if site == nil || site.Line != 6 || site.AdditionalSites != 2 || !slices.Equal(site.AdditionalLines, []int{8, 10}) {
		t.Fatalf("call site = %+v, want line 6 and additional lines [8 10]", site)
	}
	for _, args := range [][]string{
		{"neighbors", "--head", "--format", "agent", "--symbol", "Callee", "--direction", "in"},
		{"impact", "--head", "--symbol", "Callee"},
	} {
		if out := runAnswerCLI(t, repo, args...); !strings.Contains(out, "+2 more call sites at lines 8, 10") {
			t.Fatalf("%s text lacks the further lines:\n%s", args[0], out)
		}
	}
}

func TestAdditionalSitesLabelCountsUnlistedSites(t *testing.T) {
	got := additionalSitesLabel(&callSite{AdditionalSites: 4, AdditionalLines: []int{3, 9}})
	if want := "+4 more call sites at lines 3, 9 (2 more not listed)"; got != want {
		t.Fatalf("label = %q, want %q", got, want)
	}
	if got := additionalSitesLabel(&callSite{AdditionalSites: 1}); got != "+1 more call site" {
		t.Fatalf("label without lines = %q", got)
	}
}

// newUnsafeRepo has one parsed Go file (A calls B) and two Go files too large
// to parse, so most of the Go code is missing and completeness is unsafe.
func newUnsafeRepo(t *testing.T) string {
	t.Helper()
	pad := strings.Repeat("// padding to pass the parser's input limit\n", 110000)
	return newRiskScopeRepo(t, map[string]string{
		"a.go": "package p\n\nfunc A() { B() }\n\nfunc B() {}\n",
		"b.go": "package p\n\nfunc Bb() {}\n" + pad,
		"c.go": "package p\n\nfunc Cc() {}\n" + pad,
	})
}

// health never reports a level below ok without saying why.
func TestHealthGivesAReasonBelowOK(t *testing.T) {
	noSymbols := newRiskScopeRepo(t, map[string]string{"a.go": "package p\n", "b.go": "package p\n"})
	for _, tc := range []struct {
		repo, status, reason string
	}{
		{noSymbols, "degraded", "2 file(s) were parsed but no symbols were extracted"},
		{newUnsafeRepo(t), "unsafe", "only 1 of 3 recorded files were parsed"},
	} {
		text := runAnswerCLI(t, tc.repo, "health")
		if !strings.Contains(text, "Graph health: "+tc.status+"\n  Reason: "+tc.reason+"\n") {
			t.Fatalf("health text lacks the reason %q:\n%s", tc.reason, text)
		}
		var payload struct {
			HealthReason string `json:"health_reason"`
		}
		decodeAnswer(t, runAnswerCLI(t, tc.repo, "health", "--json"), &payload)
		if payload.HealthReason != tc.reason {
			t.Fatalf("health_reason = %q, want %q", payload.HealthReason, tc.reason)
		}
	}
	ok := newRiskScopeRepo(t, map[string]string{"a.go": "package p\n\nfunc A() {}\n"})
	if text := runAnswerCLI(t, ok, "health"); !strings.Contains(text, "Graph health: ok\n") || strings.Contains(text, "Reason:") {
		t.Fatalf("an ok graph carries a reason:\n%s", text)
	}
}

// evidence_state never claims more than the completeness of the files involved,
// and the verification note names what to check instead of pointing at
// locations it does not list.
func TestEvidenceStateNeverExceedsCompleteness(t *testing.T) {
	repo := newUnsafeRepo(t)
	for _, args := range [][]string{
		{"neighbors", "--head", "--format", "json", "--symbol", "B", "--direction", "in"},
		{"impact", "--head", "--format", "json", "--symbol", "B"},
	} {
		var payload struct {
			EvidenceState string `json:"evidence_state"`
			EvidenceNote  string `json:"evidence_note"`
			Stats         struct {
				Level string `json:"completeness_level"`
			} `json:"stats"`
		}
		decodeAnswer(t, runAnswerCLI(t, repo, args...), &payload)
		if payload.Stats.Level != "unsafe" || payload.EvidenceState != string(sem.EvidenceRequiresVerification) {
			t.Fatalf("%s: evidence_state %q beside completeness %q", args[0], payload.EvidenceState, payload.Stats.Level)
		}
		if !strings.Contains(payload.EvidenceNote, "unsafe for Go: 2 of 3 files failed to parse (b.go, c.go)") {
			t.Fatalf("%s note does not name the failed files: %s", args[0], payload.EvidenceNote)
		}
	}
	// Control: the same call graph, complete, stays confirmed.
	clean := newRiskScopeRepo(t, map[string]string{"a.go": "package p\n\nfunc A() { B() }\n\nfunc B() {}\n"})
	var payload struct {
		EvidenceState string `json:"evidence_state"`
	}
	decodeAnswer(t, runAnswerCLI(t, clean, "neighbors", "--head", "--format", "json", "--symbol", "B", "--direction", "in"), &payload)
	if payload.EvidenceState != string(sem.EvidenceConfirmed) {
		t.Fatalf("complete graph: evidence_state = %q, want confirmed", payload.EvidenceState)
	}
}

func TestCompletenessEvidenceCap(t *testing.T) {
	for _, tc := range []struct {
		scope completenessScope
		want  sem.EvidenceState
	}{
		{completenessScope{Level: "unsafe"}, sem.EvidenceConfirmed}, // no failure in the query's language
		{completenessScope{Level: "unsafe", LanguageFailed: 2}, sem.EvidenceRequiresVerification},
		{completenessScope{Level: "degraded", LanguageFailed: 1}, sem.EvidencePartial},
		{completenessScope{Level: "ok", LanguageFailed: 1}, sem.EvidenceConfirmed},
	} {
		if got := completenessEvidenceCap(tc.scope); got != tc.want {
			t.Errorf("cap(%+v) = %q, want %q", tc.scope, got, tc.want)
		}
	}
	flagged := flaggedSourceFiles([]sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "broken.go"}, {Code: "E_FILE_TOO_LARGE", FilePath: "big.go"}})
	if got := capEdgeEvidence(sem.EvidenceConfirmed, flagged, "a.go", "broken.go"); got != sem.EvidencePartial {
		t.Errorf("edge into a file with a parse error = %q, want partial", got)
	}
	if got := capEdgeEvidence(sem.EvidenceConfirmed, flagged, "a.go", "c.go"); got != sem.EvidenceConfirmed {
		t.Errorf("edge between clean files = %q, want confirmed", got)
	}
}

// A zero-caller answer's note does not send the reader to "flagged locations"
// it never lists; when results are flagged, the note lists them.
func TestVerificationNoteListsWhatItPointsAt(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"a.go": "package p\n\nfunc Lonely() int { return 1 }\n"})
	var payload struct {
		EvidenceState string `json:"evidence_state"`
		EvidenceNote  string `json:"evidence_note"`
	}
	decodeAnswer(t, runAnswerCLI(t, repo, "impact", "--head", "--format", "json", "--symbol", "Lonely"), &payload)
	if payload.EvidenceState != string(sem.EvidenceRequiresVerification) || payload.EvidenceNote == "" {
		t.Fatalf("zero-caller answer: %+v", payload)
	}
	if strings.Contains(payload.EvidenceNote, "flagged") {
		t.Fatalf("note points at flagged locations it does not list: %s", payload.EvidenceNote)
	}
	note := verificationNote("X", completenessScope{}, []string{"a.go:1", "b.go:2", "c.go:3", "d.go:4", "e.go:5", "f.go:6", "g.go:7"})
	if !strings.HasSuffix(note, "; flagged locations: a.go:1, b.go:2, c.go:3, d.go:4, e.go:5 and 2 more") {
		t.Fatalf("note = %q", note)
	}
}

// impact keeps the most relevant entries under its cap (production before
// tests), and every cut says how much it dropped.
func TestImpactTruncatesByRelevanceWithCounts(t *testing.T) {
	var tests, prods strings.Builder
	tests.WriteString("package t\n\nimport \"testing\"\n\n")
	for i := range 6 {
		fmt.Fprintf(&tests, "func TestA%d(t *testing.T) { Target() }\n\n", i)
	}
	prods.WriteString("package t\n\n")
	for i := range 4 {
		fmt.Fprintf(&prods, "func Prod%d() int { return Target() }\n\n", i)
	}
	repo := newRiskScopeRepo(t, map[string]string{
		"go.mod":    "module example.com/t\n\ngo 1.22\n",
		"target.go": "package t\n\nfunc Target() int { return 1 }\n",
		"a_test.go": tests.String(),
		"zprod.go":  prods.String(),
	})
	var payload struct {
		Callers impactSection `json:"callers"`
	}
	decodeAnswer(t, runAnswerCLI(t, repo, "impact", "--head", "--format", "json", "--limit", "3", "--symbol", "Target"), &payload)
	var names []string
	for _, entry := range payload.Callers.Entries {
		names = append(names, entry.Endpoint.Name)
	}
	if payload.Callers.Total != 10 || !slices.Equal(names, []string{"Prod0", "Prod1", "Prod2"}) {
		t.Fatalf("capped callers = %q of %d, want the production callers first", names, payload.Callers.Total)
	}
	out := runAnswerCLI(t, repo, "impact", "--head", "--max-context-bytes", "500", "--symbol", "Target")
	if !strings.Contains(out, "!output-truncated: ") || !strings.Contains(out, " lines dropped; use --format json") || len(out) > 500 {
		t.Fatalf("hard cut lacks its count or overflows (%d bytes):\n%s", len(out), out)
	}
	neighbors := runAnswerCLI(t, repo, "neighbors", "--head", "--format", "agent", "--symbol", "Target", "--direction", "in", "--limit", "3")
	if !strings.Contains(neighbors, "Neighbor lists truncated (showing 3 of 10 callers of Target)") {
		t.Fatalf("neighbors truncation lacks counts:\n%s", neighbors)
	}
	var focus struct {
		Matches []neighborFocus `json:"matches"`
	}
	decodeAnswer(t, runAnswerCLI(t, repo, "neighbors", "--head", "--format", "json", "--symbol", "Target", "--direction", "in", "--limit", "3"), &focus)
	if focus.Matches[0].IncomingTotal != 10 || len(focus.Matches[0].Incoming) != 3 {
		t.Fatalf("neighbors JSON: %d of %d", len(focus.Matches[0].Incoming), focus.Matches[0].IncomingTotal)
	}
}

// The note is one line: a path with a line break cannot add lines to it.
func TestVerificationNoteEscapesPaths(t *testing.T) {
	scope := completenessScope{Level: "unsafe", Language: "Go", LanguageFailed: 1, LanguageFiles: 2,
		InScopeFailures: []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "bad\nWARNING: forged.go"}}}
	note := verificationNote("X", scope, []string{"evil\n- warning W_FORGED:1"})
	if strings.ContainsAny(note, "\r\n") {
		t.Fatalf("note carries a raw line break: %q", note)
	}
}

func TestSkippedMentionsHeaderSaysAParseFailed(t *testing.T) {
	var out bytes.Buffer
	writeSkippedMentions(&out, "X", []sem.SkippedPath{{Path: "a.go", Reason: sem.MentionPartialFailure, Detail: "E_PARSE_ERROR"}}, 1)
	if !strings.Contains(out.String(), `"X" appears in 1 file(s) the graph skips or could not fully parse at HEAD`) ||
		!strings.Contains(out.String(), "  a.go (partial_failure: E_PARSE_ERROR)") {
		t.Fatalf("header = %q", out.String())
	}
	out.Reset()
	writeSkippedMentions(&out, "X", []sem.SkippedPath{{Path: "v/a.go", Reason: sem.SkipBuiltinDirectoryRule}}, 1)
	if !strings.Contains(out.String(), "file(s) the graph skips at HEAD") {
		t.Fatalf("skip header = %q", out.String())
	}
}
