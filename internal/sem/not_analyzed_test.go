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
