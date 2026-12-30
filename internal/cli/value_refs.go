package cli

import (
	"fmt"
	"slices"
	"strings"
	"unicode"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// Full snapshots record some Go values separately as X-ENTIRE:REFERENCES.
// Caller lists still exclude those uses. Dynamic callback dispatch and
// values reached through arbitrary containers can remain unresolved.
// Keep the existing query-scoped code for clients of the disclosure.
const valueReferenceDisclosureCode = "W_VALUE_REFERENCES_UNMODELLED"

// valueReferenceRelation is the relation from a user of a function to the
// function when the use passes or stores it without calling it.
const valueReferenceRelation = "X-ENTIRE:REFERENCES"

// valueReferenceSummaryLimit is how many uses the one-line form names.
const valueReferenceSummaryLimit = 3

// valueReferenceSummary is the line that keeps "Callers: none" from reading as
// "unused": how many uses of the focus as a value the graph holds, the first
// of them, and the command that lists the rest. It is "" when there are none.
func valueReferenceSummary(match neighborFocus) string {
	if match.ValueReferencesTotal == 0 {
		return ""
	}
	var uses []string
	for _, edge := range match.ValueReferences {
		if len(uses) == valueReferenceSummaryLimit {
			break
		}
		location := endpointLocation(edge.Endpoint, nil)
		if len(edge.Evidence) > 0 && edge.Evidence[0].FilePath != "" && edge.Evidence[0].StartLine > 0 {
			location = fmt.Sprintf("%s:%d", edge.Evidence[0].FilePath, edge.Evidence[0].StartLine)
		}
		uses = append(uses, fmt.Sprintf("%s (%s)", termsafe.Line(endpointDisplayName(edge.Endpoint)), termsafe.Line(location)))
	}
	more := ""
	if omitted := match.ValueReferencesTotal - len(uses); omitted > 0 {
		more = fmt.Sprintf(", +%d more", omitted)
	}
	return fmt.Sprintf("Used as a value (%d): %s%s; list with --relation %s",
		match.ValueReferencesTotal, strings.Join(uses, ", "), more, valueReferenceRelation)
}

// valueReferenceProfileNote says that the profile behind an answer reads no
// value uses of the focus's language, so their absence is not evidence. Fast
// snapshots hold them for scripts only; the Go note names its own check.
func valueReferenceProfileNote(profile string, focus neighborEndpoint) string {
	if profile == "full" || focus.External || (focus.Kind != "function" && focus.Kind != "method") {
		return ""
	}
	switch focus.Language {
	case "Python", "Java", "C#", "Rust":
		return "Uses as a value are not read in this profile; rerun with --profile full"
	}
	return ""
}

// valueReferenceNeighborNote is that note for a neighbors answer that lists
// callers or value uses, or "" for one that asks for neither.
func valueReferenceNeighborNote(response neighborResponse, focus neighborEndpoint) string {
	requested := strings.Split(response.Relation, ",")
	if !neighborDirectionQueried(response.Direction, "in") ||
		!slices.Contains(requested, "CALLS") && !slices.Contains(requested, valueReferenceRelation) {
		return ""
	}
	return valueReferenceProfileNote(response.Profile, focus)
}

// valueReferenceDisclosure returns the warning for focus, and false when the gap cannot affect it.
func valueReferenceDisclosure(focus neighborEndpoint) (sem.ProviderWarning, bool) {
	if !valueReferenceDisclosureApplies(focus) {
		return sem.ProviderWarning{}, false
	}
	return sem.ProviderWarning{
		Code:        valueReferenceDisclosureCode,
		Severity:    "info",
		EffectScope: sem.DiagnosticEffectScope(valueReferenceDisclosureCode, ""),
		EffectOnCompleteness: "references to " + focus.Name + " as a value (assigned to a variable, passed as an argument, " +
			"stored in a struct field or map) are excluded from caller counts. " +
			"In the full profile, impact lists resolved values under References. " +
			"Use neighbors --relation X-ENTIRE:REFERENCES to inspect them",
		Detail: "self-check from the repository root: " + valueReferenceGrep(focus.Name) +
			" and verify the binding of each hit",
	}, true
}

// valueReferenceDisclosureApplies reports whether focus is a Go function or method whose name can be
// placed in the self-check verbatim. A name that is not a plain identifier never reaches a shell
// command the reader may run.
func valueReferenceDisclosureApplies(focus neighborEndpoint) bool {
	if focus.External || focus.Language != "Go" || (focus.Kind != "function" && focus.Kind != "method") {
		return false
	}
	return goIdentifier(focus.Name)
}

// goIdentifier reports whether name is a Go identifier: a letter or underscore, then letters, digits
// or underscores. That excludes every quote, space and shell metacharacter.
func goIdentifier(name string) bool {
	if name == "" {
		return false
	}
	for index, r := range name {
		if r == '_' || unicode.IsLetter(r) || (index > 0 && unicode.IsDigit(r)) {
			continue
		}
		return false
	}
	return true
}

// valueReferenceGrep is the self-check. The trailing class excludes `(` so calls do not match, and the
// `$` alternative keeps a reference at the end of a line, `var x = name`, which is the common case.
func valueReferenceGrep(name string) string {
	return fmt.Sprintf("grep -rnE '(^|[^A-Za-z0-9_])%s([^(A-Za-z0-9_]|$)' --include='*.go' .", name)
}

// valueReferenceNote is the one-line agent and text form, or "" when warnings carry no disclosure for
// name. It is rendered from the warning, so text and JSON cannot disagree about whether it applies.
func valueReferenceNote(warnings []sem.ProviderWarning, name string) string {
	if !hasWarningCode(warnings, valueReferenceDisclosureCode) {
		return ""
	}
	return "Value refs outside callers: " + valueReferenceGrep(name) + " (see X-ENTIRE:REFERENCES)"
}

// withValueReferenceDisclosure returns warnings plus the disclosure for focus when it applies. The
// input is never mutated: it is the snapshot's own slice.
func withValueReferenceDisclosure(warnings []sem.ProviderWarning, focus neighborEndpoint) []sem.ProviderWarning {
	disclosure, ok := valueReferenceDisclosure(focus)
	if !ok {
		return warnings
	}
	return append(append(make([]sem.ProviderWarning, 0, len(warnings)+1), warnings...), disclosure)
}

// snapshotWarnings keeps only diagnostics about the snapshot for completeness
// banners. Query disclosures qualify an answer. Run warnings, such as a failed
// SQLite store write, appear separately after the answer.
func snapshotWarnings(warnings []sem.ProviderWarning) []sem.ProviderWarning {
	for index, warning := range warnings {
		if !notSnapshotDiagnostic(warning.Code) {
			continue
		}
		kept := append(make([]sem.ProviderWarning, 0, len(warnings)-1), warnings[:index]...)
		for _, rest := range warnings[index+1:] {
			if !notSnapshotDiagnostic(rest.Code) {
				kept = append(kept, rest)
			}
		}
		return kept
	}
	return warnings
}

func notSnapshotDiagnostic(code string) bool {
	return code == valueReferenceDisclosureCode || code == inventoryMentionDisclosureCode || code == swiftCallerDisclosureCode || sem.IsRunWarning(code)
}

// hasWarningCode reports whether warnings carry code.
func hasWarningCode(warnings []sem.ProviderWarning, code string) bool {
	for _, warning := range warnings {
		if warning.Code == code {
			return true
		}
	}
	return false
}
