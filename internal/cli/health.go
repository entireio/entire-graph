package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

func runHealth(ctx context.Context, opts Options, args []string) error {
	var indexArgs []string
	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--json":
			indexArgs = append(indexArgs, "--format", "json")
		case "--refresh":
			indexArgs = append(indexArgs, "--force")
		case "--head", "--no-network", "--strict", "--submodules":
			indexArgs = append(indexArgs, args[i])
		case "--repo", "--profile", "--workers", "--cache-dir", "--format", "--ignore-file", "--include-file", "--nested-repo":
			value, next, err := searchFlagValue(args, i)
			if err != nil {
				return err
			}
			indexArgs = append(indexArgs, args[i], value)
			i = next
		default:
			return unexpectedArgumentsError("health", opts.Version, []string{args[i]})
		}
	}
	return runIndexCommand(ctx, opts, indexArgs, true)
}

type healthCategory struct {
	Diagnostics     int  `json:"diagnostics"`
	Files           int  `json:"files"`
	IntentionalSkip bool `json:"intentional_skip"`
}

type healthResponse struct {
	indexResponse
	FamilyEngines    map[string]string         `json:"family_engines"`
	CacheFreshness   string                    `json:"cache_freshness"`
	Categories       map[string]healthCategory `json:"diagnostic_categories"`
	IntentionalSkips []sem.PartialFailure      `json:"intentional_skips"`
	// HealthReason says why completeness.health.status is below ok; empty when ok.
	HealthReason   string `json:"health_reason,omitempty"`
	Interpretation string `json:"interpretation"`
}

const healthInterpretation = "Parser diagnostics describe analysis limitations; they do not establish that source code is invalid. Diagnostic locations, when available, are in detail."

func writeHealth(out io.Writer, index indexResponse, text, refresh bool) error {
	engines, err := sem.FamilyEngines()
	if err != nil {
		return err
	}
	r := healthResponse{
		FamilyEngines:    engines,
		indexResponse:    index,
		CacheFreshness:   "built",
		Categories:       make(map[string]healthCategory),
		IntentionalSkips: []sem.PartialFailure{},
		Interpretation:   healthInterpretation,
	}
	r.HealthReason = sem.GraphHealthReason(index.Completeness.Health, index.Counts)
	if index.IndexCacheHit {
		r.CacheFreshness = "matching_index"
	} else if refresh {
		r.CacheFreshness = "rebuilt"
	}
	filesByCategory := make(map[string]map[string]bool)
	for _, failure := range index.PartialFailures {
		category := r.Categories[failure.Code]
		category.Diagnostics++
		category.IntentionalSkip = sem.IsIntentionalSkip(failure.Code)
		if filesByCategory[failure.Code] == nil {
			filesByCategory[failure.Code] = make(map[string]bool)
		}
		if failure.FilePath != "" {
			filesByCategory[failure.Code][failure.FilePath] = true
		}
		category.Files = len(filesByCategory[failure.Code])
		r.Categories[failure.Code] = category
		if category.IntentionalSkip {
			r.IntentionalSkips = append(r.IntentionalSkips, failure)
		}
	}
	if !text {
		encoder := json.NewEncoder(termsafe.NewJSONWriter(out))
		encoder.SetEscapeHTML(false)
		return encoder.Encode(r)
	}
	h := r.Completeness.Health
	fmt.Fprintf(out, "Graph health: %s\n", h.Status)
	if r.HealthReason != "" {
		fmt.Fprintf(out, "  Reason: %s\n", r.HealthReason)
	}
	fmt.Fprintf(out, "  Source files: %d; flagged: %d (%.4f%%); degradation threshold: %d%%\n",
		h.SourceFiles, h.FlaggedFiles, h.FlaggedPercentage, h.ThresholdPercentage)
	fmt.Fprintf(out, "  Revision: %s; tree: %s; profile: %s\n", termsafe.Line(r.Commit), termsafe.Line(r.Tree), termsafe.Line(r.Profile))
	fmt.Fprintf(out, "  Cache freshness: %s (%d ms)\n", r.CacheFreshness, r.IndexLatencyMS)
	fmt.Fprintf(out, "  Intentional source skips: %d\n", h.IntentionalSkippedFiles)
	fmt.Fprintf(out, "  Skipped paths: %d%s\n", r.SkippedPaths.Total, skipReasonCounts(r.SkippedPaths))
	for _, engine := range []string{"old", "next", "go"} {
		var names []string
		for name, selected := range engines {
			if selected == engine {
				names = append(names, name)
			}
		}
		if len(names) > 0 {
			sort.Strings(names)
			fmt.Fprintf(out, "  Family engine %s: %s\n", engine, strings.Join(names, ", "))
		}
	}
	fmt.Fprintln(out, "Languages (eligible source files):")
	languages := make([]string, 0, len(h.Languages))
	for language := range h.Languages {
		languages = append(languages, language)
	}
	sort.Strings(languages)
	for _, language := range languages {
		c := h.Languages[language]
		fmt.Fprintf(out, "  %s: %d source; %d flagged (%.4f%%); %d intentional skips\n",
			termsafe.Line(language), c.SourceFiles, c.FlaggedFiles, c.FlaggedPercentage, c.IntentionalSkippedFiles)
	}
	fmt.Fprintln(out, "Diagnostic categories:")
	codes := make([]string, 0, len(r.Categories))
	for code := range r.Categories {
		codes = append(codes, code)
	}
	sort.Strings(codes)
	for _, code := range codes {
		c := r.Categories[code]
		fmt.Fprintf(out, "  %s: %d diagnostics in %d files; intentional skip: %t\n",
			termsafe.Line(code), c.Diagnostics, c.Files, c.IntentionalSkip)
	}
	fmt.Fprintln(out, healthInterpretation)
	fmt.Fprintln(out, "Affected files and diagnostics:")
	for _, failure := range r.PartialFailures {
		if !sem.IsIntentionalSkip(failure.Code) {
			writeHealthDiagnostic(out, failure)
		}
	}
	fmt.Fprintln(out, "Intentional skips:")
	for _, failure := range r.IntentionalSkips {
		writeHealthDiagnostic(out, failure)
	}
	fmt.Fprintln(out, "Skipped paths:")
	shown := r.SkippedPaths.Paths
	if len(shown) > healthTextSkippedPaths {
		shown = shown[:healthTextSkippedPaths]
	}
	for _, skipped := range shown {
		writeSkippedPath(out, skipped)
	}
	if remaining := r.SkippedPaths.Total - len(shown); remaining > 0 {
		fmt.Fprintf(out, "  %d more — run with --json for the list\n", remaining)
	}
	for _, warning := range r.Warnings {
		fmt.Fprintf(out, "  Warning %s %s: %s %s\n", termsafe.Line(warning.Code), termsafe.Line(warning.FilePath), termsafe.Line(warning.EffectOnCompleteness), termsafe.Line(warning.Detail))
	}
	return nil
}

func writeHealthDiagnostic(out io.Writer, failure sem.PartialFailure) {
	fmt.Fprintf(out, "  %s (%s): %s\n", termsafe.Line(failure.FilePath), termsafe.Line(failure.Code), termsafe.Line(failure.EffectOnCompleteness))
	if failure.Detail != "" {
		fmt.Fprintf(out, "    %s\n", termsafe.Line(failure.Detail))
	}
}

// healthTextSkippedPaths caps the skipped paths health text names; the
// counts by reason above it cover every one.
const healthTextSkippedPaths = 50

// skipReasonCounts renders " (reason: n, ...)" in reason order, or "" when
// nothing was skipped.
func skipReasonCounts(report sem.SkipReport) string {
	if report.Total == 0 {
		return ""
	}
	reasons := make([]string, 0, len(report.ByReason))
	for reason := range report.ByReason {
		reasons = append(reasons, reason)
	}
	sort.Strings(reasons)
	parts := make([]string, len(reasons))
	for i, reason := range reasons {
		parts[i] = fmt.Sprintf("%s: %d", reason, report.ByReason[reason])
	}
	return " (" + strings.Join(parts, ", ") + ")"
}

func writeSkippedPath(out io.Writer, skipped sem.SkippedPath) {
	fmt.Fprintf(out, "  %s (%s)", termsafe.Line(skipped.Path), termsafe.Line(skipped.Reason))
	if skipped.Detail != "" {
		fmt.Fprintf(out, ": %s", termsafe.Line(skipped.Detail))
	}
	fmt.Fprintln(out)
}

// skippedMentionsIn is the best-effort hint for a lookup that matched nothing:
// the committed files the answer could not see that contain name (skipped,
// failed to parse per failures, or excluded by the repository's own ignore
// rules), at most a few, and how many matched in all. A failure to compute it
// leaves the answer as it was.
func skippedMentionsIn(ctx context.Context, repo string, options sem.ProviderSnapshotOptions, failures []sem.PartialFailure, name string, dir sem.DirectoryScope) ([]sem.SkippedPath, int) {
	mentions, total, err := sem.SkippedNameMentionsIn(ctx, repo, options, failures, name, dir)
	if err != nil {
		return nil, 0
	}
	return mentions, total
}

func writeSkippedMentions(out io.Writer, name string, mentions []sem.SkippedPath, total int) {
	if len(mentions) == 0 {
		return
	}
	total = max(total, len(mentions))
	where := "the graph skips"
	for _, m := range mentions {
		if m.Reason == sem.MentionPartialFailure {
			// The graph read such a file; its parse is what failed.
			where = "the graph skips or could not fully parse"
			break
		}
	}
	fmt.Fprintf(out, "%q appears in %d file(s) %s at HEAD, so it may be defined there:\n", termsafe.Line(name), total, where)
	for _, m := range mentions {
		if m.Reason == sem.MentionPartialFailure || m.Reason == sem.MentionRepoIgnored {
			fmt.Fprintf(out, "  %s (%s: %s)\n", termsafe.Line(m.Path), termsafe.Line(m.Reason), termsafe.Line(m.Detail))
			continue
		}
		fmt.Fprintf(out, "  %s (%s)\n", termsafe.Line(m.Path), termsafe.Line(m.Reason))
	}
	if more := total - len(mentions); more > 0 {
		fmt.Fprintf(out, "  ... and %d more not listed\n", more)
	}
}
