package sem

import (
	"fmt"
	"testing"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// A vendored-tree update can drop thousands of files from the index; only the first
// maxChangedNotAnalyzedListed are named and one record counts the rest.
func TestChangedNotAnalyzedIsBounded(t *testing.T) {
	t.Parallel()
	var changed []gitutil.ChangedFile
	for i := range maxChangedNotAnalyzedListed + 5 {
		changed = append(changed, gitutil.ChangedFile{Status: "M", Path: fmt.Sprintf("vendor/p%d.go", i)})
	}
	warnings := capChangedNotAnalyzed(policyExcludedWarnings(changed, nil))
	if len(warnings) != maxChangedNotAnalyzedListed+1 {
		t.Fatalf("got %d records, want %d", len(warnings), maxChangedNotAnalyzedListed+1)
	}
	summary := warnings[len(warnings)-1]
	if summary.FilePath != "" || summary.Code != ChangedNotAnalyzedCode || summary.EffectOnCompleteness != "5 more changed file(s) not analyzed and not listed" {
		t.Errorf("summary record = %#v", summary)
	}
	if got := len(ChangedNotAnalyzed(warnings)); got != maxChangedNotAnalyzedListed {
		t.Errorf("listed %d files, want %d", got, maxChangedNotAnalyzedListed)
	}
	// Control: under the cap nothing is summarized.
	if got := capChangedNotAnalyzed(warnings[:3]); len(got) != 3 {
		t.Errorf("capped a short list to %d", len(got))
	}
}

// A rename whose new side is indexed survives as an addition, so it is not "not analyzed".
func TestPolicyExcludedWarningsKeepsRenamesWithAnIndexedSide(t *testing.T) {
	t.Parallel()
	changed := []gitutil.ChangedFile{
		{Status: "R", OldPath: "vendor/a.go", Path: "a.go"},
		{Status: "M", Path: "Cargo.lock"},
	}
	admitted := []gitutil.ChangedFile{{Status: "A", Path: "a.go"}}
	warnings := policyExcludedWarnings(changed, admitted)
	if len(warnings) != 1 || warnings[0].FilePath != "Cargo.lock" || warnings[0].Detail != "lockfile; the graph index excludes machine-written lockfiles" {
		t.Fatalf("warnings = %#v", warnings)
	}
}

// The renderers move a record into "Changed, not analysed" by its effect wording. Pin that the
// existing skip records keep the wording that puts them there, and that a record for a file
// whose other side was still read does not.
func TestSkipWarningsAreListedAsChangedNotAnalyzed(t *testing.T) {
	t.Parallel()
	for _, warning := range []ProviderWarning{
		budgetSkippedFileWarning("a.go", 1, 2, 0),
		diffFileTooLargeWarning("big.go", "head version"),
		diffNonBlobWarning("sub", "gitlink"),
	} {
		if !IsChangedNotAnalyzed(warning) || !IsFileSkipped(warning) {
			t.Errorf("%s %s is not listed as changed, not analysed (effect %q)", warning.Code, warning.FilePath, warning.EffectOnCompleteness)
		}
	}
	oneSided := ProviderWarning{Code: "W_UNSUPPORTED_FILE", FilePath: "link.go",
		EffectOnCompleteness: "symbolic-link side skipped; the file side is analyzed as a one-sided change"}
	if IsChangedNotAnalyzed(oneSided) {
		t.Error("a one-sided symlink change, whose file side was analysed, is listed as not analysed")
	}
	inventory := ProviderWarning{Code: ChangedNotAnalyzedCode, FilePath: "s.css",
		EffectOnCompleteness: "declarations are compared, but no relations or dependents are resolved in this language"}
	if !IsChangedNotAnalyzed(inventory) || IsFileSkipped(inventory) {
		t.Error("an inventory-only file must be listed but not counted as skipped")
	}
}

func TestChangedNotAnalyzedOmittedReadsTheSummary(t *testing.T) {
	t.Parallel()
	var changed []gitutil.ChangedFile
	for i := range maxChangedNotAnalyzedListed + 7 {
		changed = append(changed, gitutil.ChangedFile{Status: "M", Path: fmt.Sprintf("vendor/p%d.go", i)})
	}
	warnings := capChangedNotAnalyzed(policyExcludedWarnings(changed, nil))
	if omitted, skipped := ChangedNotAnalyzedOmitted(warnings); omitted != 7 || skipped != 7 {
		t.Errorf("omitted, skipped = %d, %d; want 7, 7", omitted, skipped)
	}
	// Control: no summary, nothing omitted.
	if omitted, skipped := ChangedNotAnalyzedOmitted(warnings[:3]); omitted != 0 || skipped != 0 {
		t.Errorf("uncapped list reports %d, %d omitted", omitted, skipped)
	}
}
