package sem

import (
	"strings"
	"testing"
)

// A file whose parse failed may still hold the name a lookup missed; the
// answering snapshot's partial failure is enough to name it.
func TestSkippedNameMentionsNamesAFileWhoseParseFailed(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "ok.go", "package p\n\nfunc Fine() {}\n")
	write(t, repo, "lost.go", "package p\n\n// LostFn would be defined here if the parse had held.\n")
	write(t, repo, "other.go", "package p\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	failures := []PartialFailure{
		{Code: "E_PARSE_ERROR", FilePath: "lost.go"},
		{Code: "E_PARSE_ERROR", FilePath: "other.go"},
	}
	mentions, total, err := SkippedNameMentions(t.Context(), repo, ProviderSnapshotOptions{NoNetwork: true}, failures, "LostFn")
	if err != nil {
		t.Fatal(err)
	}
	if total != 1 || len(mentions) != 1 || mentions[0].Path != "lost.go" || mentions[0].Reason != MentionPartialFailure || mentions[0].Detail != "E_PARSE_ERROR" {
		t.Fatalf("mentions = %+v (total %d), want lost.go as a partial failure", mentions, total)
	}
	// Without the failure, a parsed file is not a place the graph lost the name.
	if mentions, _, _ := SkippedNameMentions(t.Context(), repo, ProviderSnapshotOptions{NoNetwork: true}, nil, "LostFn"); len(mentions) != 0 {
		t.Fatalf("mentions without failures = %+v", mentions)
	}
}

// Every status below ok has a reason, over a grid of the counts the status is
// computed from.
func TestGraphHealthReasonCoversEveryLevelBelowOK(t *testing.T) {
	for files := 1; files <= 8; files++ {
		for parsed := 0; parsed <= files; parsed++ {
			for flagged := 0; flagged <= files; flagged++ {
				for _, symbols := range []int{0, 3} {
					stats := ProviderStats{Files: files, ParsedFiles: parsed, Symbols: symbols}
					health := GraphHealth{
						HealthCounts: HealthCounts{SourceFiles: files, FlaggedFiles: flagged, IntentionalSkippedFiles: files - parsed},
						Status:       completenessLevel(flagged, files, parsed, symbols),
					}
					reason := GraphHealthReason(health, stats)
					if (health.Status == "ok") != (reason == "") {
						t.Fatalf("status %q with stats %+v, flagged %d: reason %q", health.Status, stats, flagged, reason)
					}
				}
			}
		}
	}
	got := GraphHealthReason(GraphHealth{HealthCounts: HealthCounts{SourceFiles: 40, FlaggedFiles: 3, FlaggedPercentage: 7.5}, Status: "degraded"},
		ProviderStats{Files: 40, ParsedFiles: 40, Symbols: 100})
	if !strings.Contains(got, "3 of 40 source files (7.5%) have parser diagnostics, at or above the 5% threshold") {
		t.Fatalf("threshold reason = %q", got)
	}
}
