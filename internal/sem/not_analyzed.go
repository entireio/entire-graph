package sem

import (
	"fmt"
	"path"
	"strings"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// ChangedNotAnalyzedCode marks a file the compared range changed whose contents the semantic
// diff does not analyze: a lockfile or another file the graph index excludes, or a file in a
// language the graph only inventories. Without it such a file left no trace at all, so a
// lockfile-only commit read as "nothing changed".
const ChangedNotAnalyzedCode = "W_CHANGED_NOT_ANALYZED"

// maxChangedNotAnalyzedListed bounds how many files are named one by one. A vendored-tree
// update can change thousands of excluded files; past this many, one summary record counts
// the rest so the result stays proportional to what was analyzed.
const maxChangedNotAnalyzedListed = 200

// fileSkippedEffectPrefix opens the effect of every per-file diagnostic whose file was not
// analyzed at all (no parser, too large, no blob content, outside the index).
const fileSkippedEffectPrefix = "file skipped"

// policyExcludedWarnings names the changed files the index policy dropped from the range:
// every entry of changed that left no file in admitted. A rename or copy whose one side is
// indexed survives in admitted as an addition or deletion and is not named here.
func policyExcludedWarnings(changed, admitted []gitutil.ChangedFile) []ProviderWarning {
	kept := make(map[string]bool, len(admitted))
	for _, file := range admitted {
		kept[file.Path] = true
	}
	var warnings []ProviderWarning
	for _, file := range changed {
		if kept[file.Path] || (file.OldPath != "" && kept[file.OldPath]) {
			continue
		}
		detail := "excluded from the graph index by .graphignore, an --ignore-file policy, or the vendored and generated-tree rules"
		if searchGeneratedBases[strings.ToLower(path.Base(file.Path))] {
			detail = "lockfile; the graph index excludes machine-written lockfiles"
		}
		warnings = append(warnings, ProviderWarning{
			Code:                 ChangedNotAnalyzedCode,
			Severity:             "info",
			FilePath:             file.Path,
			EffectOnCompleteness: fileSkippedEffectPrefix + "; it is outside the graph index, so its changes are not analyzed",
			Detail:               detail,
		})
	}
	return warnings
}

// inventoryOnlyWarnings names each parsed file whose language the graph only inventories. Its
// declarations are compared, but no relation or dependent in it is resolved. The semantic set
// is the one capabilities publishes and risk assesses by, so the three agree on the tier.
func inventoryOnlyWarnings(deltas []*fileDelta) []ProviderWarning {
	if len(deltas) == 0 {
		return nil
	}
	semantic := map[string]bool{}
	for _, language := range Capabilities().SemanticLanguages {
		semantic[language] = true
	}
	var warnings []ProviderWarning
	for _, delta := range deltas {
		if delta == nil || delta.language == "" || semantic[delta.language] {
			continue
		}
		warnings = append(warnings, ProviderWarning{
			Code:                 ChangedNotAnalyzedCode,
			Severity:             "info",
			FilePath:             delta.path,
			EffectOnCompleteness: "declarations are compared, but no relations or dependents are resolved in this language",
			Detail:               fmt.Sprintf("%s is an inventory-only language: declarations are compared, relations and dependents are not", delta.language),
		})
	}
	return warnings
}

// capChangedNotAnalyzed keeps the first maxChangedNotAnalyzedListed records and replaces the
// rest with one record that counts them, and counts how many of those were skipped outright
// (see ChangedNotAnalyzedOmitted).
func capChangedNotAnalyzed(warnings []ProviderWarning) []ProviderWarning {
	if len(warnings) <= maxChangedNotAnalyzedListed {
		return warnings
	}
	omitted := warnings[maxChangedNotAnalyzedListed:]
	skipped := 0
	for _, warning := range omitted {
		if IsFileSkipped(warning) {
			skipped++
		}
	}
	capped := append([]ProviderWarning(nil), warnings[:maxChangedNotAnalyzedListed]...)
	return append(capped, ProviderWarning{
		Code:                 ChangedNotAnalyzedCode,
		Severity:             "info",
		EffectOnCompleteness: fmt.Sprintf(omittedEffectFormat, len(omitted)),
		Detail:               fmt.Sprintf(omittedDetailFormat, maxChangedNotAnalyzedListed, skipped),
	})
}

// The summary record's wording, shared by capChangedNotAnalyzed and ChangedNotAnalyzedOmitted.
const (
	omittedEffectFormat = "%d more changed file(s) not analyzed and not listed"
	omittedDetailFormat = "only the first %d changed files that are not analyzed are named; %d of the rest were skipped outright"
)

// ChangedNotAnalyzedOmitted reads the summary record capChangedNotAnalyzed leaves: how many
// changed files that are not analyzed went unnamed, and how many of those were skipped
// outright rather than compared by declaration only. Both are 0 without a summary.
func ChangedNotAnalyzedOmitted(warnings []ProviderWarning) (omitted, skipped int) {
	for _, warning := range warnings {
		if warning.Code != ChangedNotAnalyzedCode || warning.FilePath != "" {
			continue
		}
		var count, listed, skippedCount int
		if _, err := fmt.Sscanf(warning.EffectOnCompleteness, omittedEffectFormat, &count); err != nil {
			continue
		}
		if _, err := fmt.Sscanf(warning.Detail, omittedDetailFormat, &listed, &skippedCount); err != nil {
			continue
		}
		omitted += count
		skipped += skippedCount
	}
	return omitted, skipped
}

// ChangedNotAnalyzed returns the warnings that name a changed file the diff did not analyze,
// once per file, in their original order: W_CHANGED_NOT_ANALYZED, and every per-file record
// whose effect says the file was skipped (no parser, too large, no blob content, budget). A
// record without a file path is not returned; it stays an ordinary warning.
func ChangedNotAnalyzed(warnings []ProviderWarning) []ProviderWarning {
	listed, _ := SplitChangedNotAnalyzed(warnings)
	return listed
}

// SplitChangedNotAnalyzed separates the records ChangedNotAnalyzed lists from every other
// warning, so a renderer can list the first group once and keep it out of its warnings.
func SplitChangedNotAnalyzed(warnings []ProviderWarning) (listed, rest []ProviderWarning) {
	seen := map[string]bool{}
	for _, warning := range warnings {
		if !IsChangedNotAnalyzed(warning) {
			rest = append(rest, warning)
			continue
		}
		if seen[warning.FilePath] {
			continue
		}
		seen[warning.FilePath] = true
		listed = append(listed, warning)
	}
	return listed, rest
}

// ChangedNotAnalyzedReason is the reason a listed file is given: the record's detail, or its
// effect when it has none.
func ChangedNotAnalyzedReason(warning ProviderWarning) string {
	if warning.Detail != "" {
		return warning.Detail
	}
	return warning.EffectOnCompleteness
}

// IsChangedNotAnalyzed reports whether warning names a changed file the diff did not analyze.
func IsChangedNotAnalyzed(warning ProviderWarning) bool {
	return warning.FilePath != "" && (warning.Code == ChangedNotAnalyzedCode || IsFileSkipped(warning))
}

// IsFileSkipped reports whether warning names a changed file that was not read at all, as
// opposed to one whose declarations were compared without relations (inventory-only).
func IsFileSkipped(warning ProviderWarning) bool {
	return warning.FilePath != "" && strings.HasPrefix(warning.EffectOnCompleteness, fileSkippedEffectPrefix)
}
