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
// rest with one record that counts them.
func capChangedNotAnalyzed(warnings []ProviderWarning) []ProviderWarning {
	if len(warnings) <= maxChangedNotAnalyzedListed {
		return warnings
	}
	omitted := len(warnings) - maxChangedNotAnalyzedListed
	capped := append([]ProviderWarning(nil), warnings[:maxChangedNotAnalyzedListed]...)
	return append(capped, ProviderWarning{
		Code:                 ChangedNotAnalyzedCode,
		Severity:             "info",
		EffectOnCompleteness: fmt.Sprintf("%d more changed file(s) not analyzed and not listed", omitted),
		Detail:               fmt.Sprintf("only the first %d changed files that are not analyzed are named", maxChangedNotAnalyzedListed),
	})
}

// ChangedNotAnalyzed returns the warnings that name a changed file the diff did not analyze,
// once per file, in their original order: W_CHANGED_NOT_ANALYZED, and every per-file record
// whose effect says the file was skipped (no parser, too large, no blob content, budget). A
// record without a file path is not returned; it stays an ordinary warning.
func ChangedNotAnalyzed(warnings []ProviderWarning) []ProviderWarning {
	var listed []ProviderWarning
	seen := map[string]bool{}
	for _, warning := range warnings {
		if !IsChangedNotAnalyzed(warning) || seen[warning.FilePath] {
			continue
		}
		seen[warning.FilePath] = true
		listed = append(listed, warning)
	}
	return listed
}

// IsChangedNotAnalyzed reports whether warning names a changed file the diff did not analyze.
func IsChangedNotAnalyzed(warning ProviderWarning) bool {
	if warning.FilePath == "" {
		return false
	}
	return warning.Code == ChangedNotAnalyzedCode || strings.HasPrefix(warning.EffectOnCompleteness, fileSkippedEffectPrefix)
}
