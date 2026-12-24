package cli

import (
	"fmt"
	"path/filepath"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// An evidence_state says how far an answer can be trusted at face value, and
// the graph's own completeness bounds that: a caller list read from a snapshot
// whose Go files mostly failed to parse cannot be "confirmed" however exact
// each edge it did find is. These caps keep the two from contradicting each
// other ("confirmed" beside "unsafe").

// completenessEvidenceCap is the most an answer's evidence_state may claim
// given the query-relative completeness scope: no cap when no failure can
// affect the query's language, "partial" for a degraded snapshot and
// "requires_verification" for an unsafe one.
func completenessEvidenceCap(scope completenessScope) sem.EvidenceState {
	if scope.LanguageFailed == 0 && len(scope.InScopeFailures) == 0 && len(scope.InScopeWarnings) == 0 {
		return sem.EvidenceConfirmed
	}
	switch scope.Level {
	case "unsafe":
		return sem.EvidenceRequiresVerification
	case "degraded":
		return sem.EvidencePartial
	}
	return sem.EvidenceConfirmed
}

// flaggedSourceFiles are the files whose own parse failed in a way that can
// lose code facts: an edge that starts or ends in one is at most "partial".
func flaggedSourceFiles(failures []sem.PartialFailure) map[string]bool {
	flagged := map[string]bool{}
	for _, failure := range failures {
		if failure.FilePath == "" || sem.IsIntentionalSkip(failure.Code) || !sem.PartialFailureAffectsCode(failure) {
			continue
		}
		flagged[filepath.ToSlash(failure.FilePath)] = true
	}
	return flagged
}

// capEdgeEvidence lowers state to "partial" when either end of the edge lies in
// a flagged file.
func capEdgeEvidence(state sem.EvidenceState, flagged map[string]bool, paths ...string) sem.EvidenceState {
	for _, path := range paths {
		if path != "" && flagged[filepath.ToSlash(path)] {
			return sem.WorstEvidenceState(state, sem.EvidencePartial)
		}
	}
	return state
}

// maxNoteLocations bounds how many flagged locations a verification note names.
const maxNoteLocations = 5

// verificationNote is sem.EvidenceVerificationNote made specific to one
// answer. It is printed as one line, so every path in it is escaped
// (termsafe.Line): when completeness capped the verdict it names the files whose parse
// failed, and it lists the locations of the requires_verification results it
// tells the reader to check, so it never points at locations it does not show.
func verificationNote(name string, scope completenessScope, flagged []string) string {
	note := sem.EvidenceVerificationNote(name)
	if completenessEvidenceCap(scope) != sem.EvidenceConfirmed {
		failed := make([]string, 0, len(scope.InScopeFailures))
		for _, failure := range scope.InScopeFailures {
			failed = append(failed, termsafe.Line(failure.FilePath))
		}
		language := termsafe.Line(scope.Language)
		if language == "" {
			language = "source"
		}
		prefix := fmt.Sprintf("the graph is %s for %s: %d of %d files failed to parse", scope.Level, language, scope.LanguageFailed, scope.LanguageFiles)
		if len(failed) > 0 {
			prefix += " (" + strings.Join(failed, ", ")
			if more := scope.LanguageFailed - len(failed); more > 0 {
				prefix += fmt.Sprintf(" and %d more", more)
			}
			prefix += ")"
		}
		note = prefix + ", so relationships in them are missing; " + note
	}
	if len(flagged) > 0 {
		shown := flagged[:min(len(flagged), maxNoteLocations)]
		escaped := make([]string, len(shown))
		for i, location := range shown {
			escaped[i] = termsafe.Line(location)
		}
		note += "; flagged locations: " + strings.Join(escaped, ", ")
		if more := len(flagged) - len(shown); more > 0 {
			note += fmt.Sprintf(" and %d more", more)
		}
	}
	return note
}

// endpointLocation is where a flagged result is written: the call site when
// known, else the endpoint's definition line.
func endpointLocation(endpoint neighborEndpoint, site *callSite) string {
	if site != nil && site.FilePath != "" && site.Line > 0 {
		return fmt.Sprintf("%s:%d", site.FilePath, site.Line)
	}
	if endpoint.FilePath == "" {
		return endpointDisplayName(endpoint)
	}
	if endpoint.StartLine > 0 {
		return fmt.Sprintf("%s:%d", endpoint.FilePath, endpoint.StartLine)
	}
	return endpoint.FilePath
}

// evidenceOrder ranks evidence states from most to least certain, for ordering.
func evidenceOrder(state sem.EvidenceState) int {
	switch state {
	case sem.EvidenceConfirmed, "":
		return 0
	case sem.EvidencePartial:
		return 1
	}
	return 2
}
