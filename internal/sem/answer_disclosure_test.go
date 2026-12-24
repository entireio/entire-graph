package sem

import (
	"fmt"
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

// Every status below ok has a reason that names the rule which set it, over a
// grid of snapshots run through calculateGraphHealth itself.
func TestGraphHealthReasonCoversEveryLevelBelowOK(t *testing.T) {
	const fallback = "source files have parser diagnostics, "
	for files := 1; files <= 8; files++ {
		for skipped := 0; skipped <= files; skipped++ {
			for flagged := 0; flagged+skipped <= files; flagged++ {
				for _, symbols := range []int{0, 3} {
					var records []FileRecord
					var failures []PartialFailure
					for i := range files {
						path := fmt.Sprintf("f%d.go", i)
						records = append(records, FileRecord{Path: path, Language: "Go"})
						switch {
						case i < skipped:
							failures = append(failures, PartialFailure{Code: "E_FILE_TOO_LARGE", FilePath: path})
						case i < skipped+flagged:
							failures = append(failures, PartialFailure{Code: "E_PARSE_ERROR", FilePath: path})
						}
					}
					stats := ProviderStats{Files: files, ParsedFiles: files - skipped, Symbols: symbols}
					health := calculateGraphHealth(records, failures, stats)
					reason := GraphHealthReason(health, stats)
					if (health.Status == "ok") != (reason == "") || strings.Contains(reason, fallback) {
						t.Fatalf("files %d skipped %d flagged %d symbols %d: status %q, reason %q",
							files, skipped, flagged, symbols, health.Status, reason)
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

// A file too large to read is named only when Git finds the name as a whole
// word, with its case: a longer identifier or another case is not a mention.
func TestSkippedNameMentionsChecksWholeWordsInUnreadFiles(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	pad := strings.Repeat("// padding to pass the parser's input limit\n", 110000)
	write(t, repo, "near.go", "package p\n\nfunc BigFnHelper() {}\nfunc bigfn() {}\n"+pad)
	write(t, repo, "exact.go", "package p\n\nfunc BigFn() {}\n"+pad)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	failures := []PartialFailure{{Code: "E_FILE_TOO_LARGE", FilePath: "near.go"}, {Code: "E_FILE_TOO_LARGE", FilePath: "exact.go"}}
	mentions, total, err := SkippedNameMentions(t.Context(), repo, ProviderSnapshotOptions{NoNetwork: true}, failures, "BigFn")
	if err != nil {
		t.Fatal(err)
	}
	if total != 1 || len(mentions) != 1 || mentions[0].Path != "exact.go" || mentions[0].Reason != SkipSize {
		t.Fatalf("mentions = %+v (total %d), want only exact.go", mentions, total)
	}
}

// An ignored file too large to read is still searched, by Git, for the name.
func TestSkippedNameMentionsSearchesAnOversizedIgnoredFile(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	pad := strings.Repeat("// padding to pass the parser's input limit\n", 110000)
	write(t, repo, ".graphignore", "gen/\n")
	write(t, repo, "a.go", "package p\n")
	write(t, repo, "gen/huge.go", "package gen\n\nfunc HugeFn() {}\n"+pad)
	write(t, repo, "gen/near.go", "package gen\n\nfunc HugeFnX() {}\n"+pad)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	mentions, total, err := SkippedNameMentions(t.Context(), repo, ProviderSnapshotOptions{NoNetwork: true}, nil, "HugeFn")
	if err != nil {
		t.Fatal(err)
	}
	if total != 1 || len(mentions) != 1 || mentions[0].Path != "gen/huge.go" || mentions[0].Reason != MentionRepoIgnored {
		t.Fatalf("mentions = %+v (total %d), want gen/huge.go as repo_ignored", mentions, total)
	}
}
