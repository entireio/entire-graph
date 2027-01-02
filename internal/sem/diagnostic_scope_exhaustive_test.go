package sem

import (
	"testing"

	"github.com/entireio/entire-graph/internal/testenv"
)

// Check both emitters. A diagnostic can move from the host into the
// companion without changing its public scope.
func TestEveryDiagnosticCodeHasAnEffectScope(t *testing.T) {
	t.Parallel()
	found := testenv.EmittedDiagnosticCodes(t, "../..")
	// The scan itself must work: it has to see codes from both packages that
	// emit them, or an empty walk would pass vacuously.
	for _, known := range []string{"E_GO_ROUTE_BUDGET_EXCEEDED", "E_PARSE_ERROR", GoGrammarGapCode, "W_VALUE_REFERENCES_UNMODELLED", "E_REPO_IGNORE_UNREADABLE"} {
		if _, ok := found[known]; !ok {
			t.Fatalf("source scan missed %s; found %d codes", known, len(found))
		}
	}
	for code, position := range found {
		file := fileScopedDiagnosticCodes[code]
		_, snapshot := snapshotDiagnosticPreservesInventory[code]
		switch {
		case !file && !snapshot:
			t.Errorf("%s (%s) has no effect scope: add it to fileScopedDiagnosticCodes if its loss is confined to the file it names, otherwise to snapshotDiagnosticPreservesInventory", code, position)
		case file && snapshot:
			t.Errorf("%s (%s) is classified as both file- and snapshot-scoped", code, position)
		}
	}
	for _, table := range []map[string]bool{fileScopedDiagnosticCodes, snapshotDiagnosticPreservesInventory} {
		for code := range table {
			if _, ok := found[code]; !ok {
				t.Errorf("%s is classified but no source file emits it; remove it from its scope table", code)
			}
		}
	}
}

func TestEffectScopeStampNeverMutatesItsInput(t *testing.T) {
	t.Parallel()

	warnings := []ProviderWarning{{Code: GoGrammarGapCode, FilePath: "a.go"}, {Code: "W_WORKTREE_SNAPSHOT"}}
	stamped := withWarningEffectScopes(warnings)
	if warnings[0].EffectScope != "" || warnings[1].EffectScope != "" {
		t.Fatalf("input mutated: %+v", warnings)
	}
	if stamped[0].EffectScope != EffectScopeFile || stamped[1].EffectScope != EffectScopeSnapshot {
		t.Fatalf("stamped = %+v", stamped)
	}
	failures := []PartialFailure{{Code: "E_MINIFIED", FilePath: "a.json"}, {Code: "E_REPO_IGNORE_UNREADABLE", FilePath: "vendor"}}
	stampedFailures := withFailureEffectScopes(failures)
	if failures[0].EffectScope != "" || stampedFailures[0].EffectScope != EffectScopeFile || stampedFailures[1].EffectScope != EffectScopeSnapshot {
		t.Fatalf("failures %+v stamped %+v", failures, stampedFailures)
	}
	// A wrong stored scope is corrected, not trusted.
	wrong := []PartialFailure{{Code: "E_REPO_IGNORE_UNREADABLE", FilePath: "vendor", EffectScope: EffectScopeFile}}
	if got := withFailureEffectScopes(wrong); got[0].EffectScope != EffectScopeSnapshot {
		t.Fatalf("stored scope trusted: %+v", got)
	}
}
