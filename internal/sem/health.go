package sem

import (
	"fmt"
	"path/filepath"
)

// DegradationThresholdPercent is inclusive. Compare integer counts for status;
// floating point is used only for reporting the percentage.
const DegradationThresholdPercent = 5

// IsIntentionalSkip separates policy skips from meaningful parser failures.
func IsIntentionalSkip(code string) bool { return intentionalSkipFailureCodes[code] }

type HealthCounts struct {
	Status                  string  `json:"status,omitempty"`
	SourceFiles             int     `json:"source_files"`
	FlaggedFiles            int     `json:"flagged_files"`
	FlaggedPercentage       float64 `json:"flagged_percentage"`
	IntentionalSkippedFiles int     `json:"intentional_skipped_files"`
	// UnsupportedDialectFiles are those intentional skips that were parsed: the
	// graph holds what the shared SQL rules could read of them.
	UnsupportedDialectFiles int `json:"unsupported_dialect_files,omitempty"`
}

// GraphHealth describes the snapshot's scope (which may be query-selected).
// Diagnostics remain in partial_failures even when the status is ok.
type GraphHealth struct {
	HealthCounts
	ThresholdPercentage int                     `json:"threshold_percentage"`
	Status              string                  `json:"status"`
	Languages           map[string]HealthCounts `json:"languages"`
}

// sourceFileLanguage is the single eligibility policy. Recognized programming,
// template, stylesheet and interface languages, including inventory-only ones,
// count as source. Documentation, configuration and data formats do not. Use
// the parser's resolved language first, including content-routed shell scripts
// and mixed-language components. Unknown files are not assumed to be source.
func sourceFileLanguage(path, language string) (string, bool) {
	return languageRouter(RustEngineEnabled).sourceFileLanguage(path, language)
}

func (r languageRouter) sourceFileLanguage(path, language string) (string, bool) {
	if language == "" {
		if spec, ok := r.forPath(path); ok {
			language = spec.language
		} else if unsupportedLanguageHint(path) != "" {
			language = "Unsupported"
		}
	}
	switch language {
	case "", "Markdown", "reStructuredText", "Textile", "TeX", "BibTeX",
		"Mermaid", "VuePress", "Diff", "Patch", "JSON", "JSON5", "YAML",
		"TOML", "XML", "INI", "RON", "Property List", "HCL", "CUE",
		"Go Module", "Kustomize", "Dockerfile", "Make", "CMake", "Cabal", "MSBuild Project",
		"Bicep", "Dhall", "Nix", "Puppet", "Augeas", "Babel Config",
		"EditorConfig", "Dotenv", "Git Ignore", "NPM Config", "Homebrew Bundle",
		"Bundler", "Pip Requirements", "RubyGems", "Just", "Rake":
		return language, false
	default:
		return language, true
	}
}

// calculateGraphHealth includes source files omitted on read/parser failures,
// which have diagnostics but no FileRecord. A path contributes once regardless
// of how many phases or diagnostic categories flagged it. Policy-excluded files
// with neither a record nor a diagnostic are outside the snapshot's scope.
func calculateGraphHealth(files []FileRecord, failures []PartialFailure, stats ProviderStats) GraphHealth {
	health := GraphHealth{
		ThresholdPercentage: DegradationThresholdPercent,
		Languages:           make(map[string]HealthCounts),
	}
	languages := make(map[string]string)
	parsed := make(map[string]bool)
	flagged := make(map[string]bool)
	skipped := make(map[string]bool)
	dialects := make(map[string]bool)
	route := newLanguageRouter()
	for _, file := range files {
		if language, eligible := route.sourceFileLanguage(file.Path, file.Language); eligible {
			path := filepath.ToSlash(filepath.Clean(file.Path))
			languages[path] = language
			parsed[path] = true
		}
	}
	isolated := make(map[string]bool)
	for _, failure := range failures {
		if failure.FilePath == "" {
			continue // repository diagnostics have no source-file numerator
		}
		path := filepath.ToSlash(filepath.Clean(failure.FilePath))
		language, exists := languages[path]
		if !exists {
			var eligible bool
			language, eligible = route.sourceFileLanguage(path, failure.Language)
			if !eligible {
				continue
			}
			languages[path] = language
		}
		if failure.Code == UnsupportedDialectCode {
			// Partly read, unlike the skips below. It is no failure either, so
			// it must not make the graph of the other files look unsafe.
			skipped[path], dialects[path] = true, true
		} else if intentionalSkipFailureCodes[failure.Code] {
			skipped[path] = true
			delete(parsed, path)
		} else {
			flagged[path] = true
			switch failure.Code {
			case "E_PARSE_CRASH", "E_PARSE_MEMORY", "E_PARSE_BUDGET", "E_PARSE_TIMEOUT", "E_PARSE_WORKER":
				isolated[language] = true
			}
		}
	}
	for path, language := range languages {
		counts := health.Languages[language]
		counts.SourceFiles++
		if isolated[language] {
			counts.Status = "degraded"
		}
		if flagged[path] {
			counts.FlaggedFiles++
		}
		if skipped[path] {
			counts.IntentionalSkippedFiles++
		}
		if dialects[path] {
			counts.UnsupportedDialectFiles++
		}
		counts.FlaggedPercentage = flaggedPercentage(counts.FlaggedFiles, counts.SourceFiles)
		health.Languages[language] = counts
	}
	health.SourceFiles = len(languages)
	health.FlaggedFiles = len(flagged)
	health.IntentionalSkippedFiles = len(skipped)
	health.UnsupportedDialectFiles = len(dialects)
	health.FlaggedPercentage = flaggedPercentage(health.FlaggedFiles, health.SourceFiles)
	health.Status = completenessLevel(health.FlaggedFiles, health.SourceFiles, len(parsed), stats.Symbols)
	// Retain existing recorded-file and empty/unusable-graph safeguards even
	// when there are no eligible source files. Non-source files can never
	// dilute a source failure or soften an unsafe result.
	guard := completenessLevel(0, stats.Files, stats.ParsedFiles, stats.Symbols)
	if guard == "unsafe" || (guard == "degraded" && health.Status == "ok") {
		health.Status = guard
	}
	// A failed parser always degrades the affected language, even in a
	// large repository. Preserve stronger repository-wide safety signals.
	if len(isolated) > 0 && health.Status == "ok" {
		health.Status = "degraded"
	}
	if health.Status == "ok" && mostlyUnreadDialects(health) {
		health.Status = "degraded"
	}
	return health
}

// mostlyUnreadDialects applies the quarter that completenessDecision allows for
// unparsed files to those that were not fully read. Files in an unsupported
// dialect can degrade a graph, but never make it unsafe.
func mostlyUnreadDialects(health GraphHealth) bool {
	return health.UnsupportedDialectFiles > 0 && health.IntentionalSkippedFiles*4 > health.SourceFiles
}

func flaggedPercentage(flagged, total int) float64 {
	if total == 0 {
		return 0 // no eligible source: 0%, subject to the graph safeguards
	}
	return 100 * float64(flagged) / float64(total)
}

// GraphHealthReason says why health is below "ok", so a degraded or unsafe
// status never stands without one. It replays the decision calculateGraphHealth
// made (completenessDecision over the source counts, then the recorded-file
// guard) and phrases the rule that set the level. It is derived when a report
// is rendered rather than stored, so a cached snapshot gets one too. The parsed
// source count is not stored and is taken as source files minus intentional
// skips; should that replay not reach the stored status, the reason states the
// counts instead of naming a rule that did not fire. It is empty for "ok".
func GraphHealthReason(health GraphHealth, stats ProviderStats) string {
	if health.Status == "" || health.Status == "ok" {
		return ""
	}
	sources, flagged, skipped := health.SourceFiles, health.FlaggedFiles, health.IntentionalSkippedFiles
	// Files in an unsupported dialect were parsed.
	skipped -= health.UnsupportedDialectFiles
	parsedSources := max(sources-skipped, 0)
	level, rule := completenessDecision(flagged, sources, parsedSources, stats.Symbols)
	files, parsed, unit := sources, parsedSources, "source"
	guard, guardRule := completenessDecision(0, stats.Files, stats.ParsedFiles, stats.Symbols)
	if guard == "unsafe" || (guard == "degraded" && level == "ok") {
		level, rule = guard, guardRule
		files, parsed, unit = stats.Files, stats.ParsedFiles, "recorded"
	}
	if level == "ok" && health.Status == "degraded" && mostlyUnreadDialects(health) {
		return fmt.Sprintf("%d of %d source files are in SQL dialects that are not fully read yet, and with %d other skipped files more than a quarter of the sources is incomplete",
			health.UnsupportedDialectFiles, sources, skipped)
	}
	if level == health.Status {
		switch rule {
		case completenessRuleMostUnparsed:
			return fmt.Sprintf("only %d of %d %s files were parsed%s", parsed, files, unit, skippedClause(unit, skipped))
		case completenessRuleNoSymbols:
			return fmt.Sprintf("%d file(s) were parsed but no symbols were extracted", parsed)
		case completenessRuleQuarterFailed:
			return fmt.Sprintf("%d of %d source files (%.1f%%) have parser diagnostics, more than a quarter", flagged, sources, health.FlaggedPercentage)
		case completenessRuleQuarterUnparsed:
			return fmt.Sprintf("%d of %d %s files were not parsed, more than a quarter%s", files-parsed, files, unit, skippedClause(unit, skipped))
		case completenessRuleThreshold:
			return fmt.Sprintf("%d of %d source files (%.1f%%) have parser diagnostics, at or above the %d%% threshold", flagged, sources, health.FlaggedPercentage, DegradationThresholdPercent)
		}
	}
	return fmt.Sprintf("%d of %d source files have parser diagnostics, %d were skipped intentionally, and %d of %d recorded files were parsed into %d symbols",
		flagged, sources, skipped, stats.ParsedFiles, stats.Files, stats.Symbols)
}

func skippedClause(unit string, skipped int) string {
	if unit != "source" || skipped == 0 {
		return ""
	}
	return fmt.Sprintf("; %d were skipped intentionally (too large, minified or generated)", skipped)
}
