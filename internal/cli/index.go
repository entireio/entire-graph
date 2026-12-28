package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

type indexFlags struct {
	checkoutFlags
	Workers      int
	Repo         string
	Profile      string
	CacheDir     string
	Format       string
	IgnoreFiles  []string
	IncludeFiles []string
	// Report is the optional path for the Markdown report. Only this
	// mode collects symbol-kind and file counts during indexing.
	Report      string
	ForceReport bool // Permit replacing a file other than an unmodified report.
	Force       bool // Rebuild the committed-tree snapshot.
	// Strict turns any structural failure into exit status ExitIncomplete,
	// after the partial graph has been cached and reported as usual.
	Strict bool
}

type indexResponse struct {
	Checkouts []sem.Checkout `json:"checkouts,omitempty"`
	sem.IndexResolutionStats
	Store           sem.IndexStoreStats    `json:"store_publication"`
	FilesNotReused  []sem.IndexMiss        `json:"files_not_reused"`
	PhaseTimings    sem.IndexTimings       `json:"phase_timings_ms"`
	FormatVersion   int                    `json:"format_version"`
	Provider        string                 `json:"provider"`
	ProviderVersion string                 `json:"provider_version"`
	RepoRoot        string                 `json:"repo_root"`
	Commit          string                 `json:"commit"`
	Tree            string                 `json:"tree"`
	Profile         string                 `json:"profile"`
	FilesReused     int                    `json:"files_reused"`
	IndexCacheHit   bool                   `json:"index_cache_hit"`
	IndexLatencyMS  int64                  `json:"index_latency_ms"`
	Counts          sem.ProviderStats      `json:"counts"`
	Warnings        []sem.ProviderWarning  `json:"warnings"`
	PartialFailures []sem.PartialFailure   `json:"partial_failures"`
	Completeness    sem.CompletenessReport `json:"completeness"`
	// SkippedPaths counts and lists, by reason, the committed paths the graph
	// leaves out, including those with no partial failure of their own.
	SkippedPaths sem.SkipReport `json:"skipped_paths"`
}

func runIndex(ctx context.Context, opts Options, args []string) error {
	return runIndexCommand(ctx, opts, args, false)
}

// Health uses exactly the index transaction, including cache matching,
// persistence checks and force-refresh invalidation of derived query entries.
func runIndexCommand(ctx context.Context, opts Options, args []string, health bool) error {
	flags, rest, err := parseIndexCommandArgs(args)
	if err != nil {
		return err
	}
	flags.Workers, err = opts.Env.resolveWorkers(flags.Workers)
	if err != nil {
		return err
	}
	if len(rest) != 0 {
		command := "index"
		if health {
			command = "health"
		}
		return unexpectedArgumentsError(command, opts.Version, rest)
	}
	if health && flags.Format == "" {
		flags.Format = "text"
	}
	// Format resolution: an explicit --format wins; otherwise pick by audience —
	// a human at a terminal gets the readable summary, a pipe/CI gets the
	// schema-versioned JSON (the machine contract, unchanged).
	var outputText bool
	switch flags.Format {
	case "json":
		outputText = false
	case "text":
		outputText = true
	case "", "auto":
		outputText = isTerminal(opts.Stdout)
	default:
		return fmt.Errorf("index --format must be json, text, or auto, got %q", flags.Format)
	}
	profile, err := parseProfile(flags.Profile)
	if err != nil {
		return err
	}
	ctx, repo, err := flags.resolveCheckout(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	cacheDir := resolveRepoCacheDir(ctx, repo, flags.CacheDir, opts.Env.PluginDataDir)
	if cacheDir == "" {
		return errors.New("index requires --cache-dir or ENTIRE_PLUGIN_DATA_DIR: this platform has no resolvable per-user cache directory")
	}
	var reused int
	var misses []sem.IndexMiss
	var resolution sem.IndexResolutionStats
	var timings sem.IndexTimings
	var store sem.IndexStoreStats
	snapOptions := sem.ProviderSnapshotOptions{
		Workers:          flags.Workers,
		IndexResolution:  &resolution,
		IndexFilesReused: &reused,
		IndexMisses:      &misses,
		IndexTimings:     &timings,
		IndexStore:       &store,
		NoNetwork:        true,
		Profile:          profile,
		IgnoreFiles:      flags.IgnoreFiles,
		IncludeFiles:     flags.IncludeFiles,
		ForceRebuild:     flags.Force,
	}
	// Draw a live progress bar on stderr when it's a terminal. It only fires on a
	// cache miss (the build emits the events); a cache hit returns instantly with
	// nothing drawn. stdout is left untouched so piped JSON stays clean.
	var bar *progressBar
	var finishProgress func()
	if isTerminal(opts.Stderr) {
		bar = newProgressBar(opts.Stderr, "indexing")
		bar.showParseETA = true
		snapOptions.Progress = func(e sem.ProgressEvent) { bar.update(e) }
	} else if !health && opts.Stderr != nil && !sameIndexOutput(opts.Stdout, opts.Stderr) {
		snapOptions.Progress, finishProgress = indexProgressLines(ctx, opts.Stderr)
	}
	if health {
		progress := snapOptions.Progress
		announced := false
		snapOptions.Progress = func(e sem.ProgressEvent) {
			if !announced {
				fmt.Fprintln(opts.Stderr, "Building committed HEAD index for health report...")
				announced = true
			}
			if progress != nil {
				progress(e)
			}
		}
	}
	started := time.Now()
	var header sem.SnapshotHeader
	var cacheHit bool
	var counts sem.IndexSymbolCounts
	if flags.Report == "" {
		header, cacheHit, err = sem.PreindexProviderSummary(ctx, repo, opts.Version, snapOptions, cacheDir)
	} else {
		header, cacheHit, err = sem.PreindexProviderReport(ctx, repo, opts.Version, snapOptions, cacheDir, &counts)
	}
	if finishProgress != nil {
		finishProgress()
	}
	if bar != nil {
		bar.clear()
	}
	if err != nil {
		return explainMissingHead(ctx, repo, err)
	}
	warnings := header.Warnings
	if warnings == nil {
		warnings = []sem.ProviderWarning{}
	}
	partialFailures := header.PartialFailures
	if partialFailures == nil {
		partialFailures = []sem.PartialFailure{}
	}
	response := indexResponse{
		Checkouts:            header.Checkouts,
		FormatVersion:        1,
		Provider:             sem.ProviderName,
		ProviderVersion:      opts.Version,
		RepoRoot:             header.RepoRoot,
		Commit:               header.Commit,
		Tree:                 header.Tree,
		Profile:              header.Profile,
		IndexResolutionStats: resolution,
		FilesReused:          reused,
		FilesNotReused:       misses,
		PhaseTimings:         timings,
		Store:                store,
		IndexCacheHit:        cacheHit,
		IndexLatencyMS:       time.Since(started).Milliseconds(),
		Counts:               header.Stats,
		Warnings:             warnings,
		PartialFailures:      partialFailures,
		Completeness:         header.Completeness,
	}
	// The skip report is an account of the index, not part of it: a failure
	// to list it is a warning, so the index result still reaches the caller.
	response.SkippedPaths, err = sem.CommittedSkipReport(ctx, repo, header.Commit, snapOptions, partialFailures)
	if err != nil {
		response.SkippedPaths = sem.SkipReport{ByReason: map[string]int{}, Paths: []sem.SkippedPath{}}
		response.Warnings = append(response.Warnings, sem.ProviderWarning{
			Code:                 "W_SKIP_REPORT_UNAVAILABLE",
			Severity:             "warning",
			EffectOnCompleteness: "skipped paths could not be listed; skipped_paths may be incomplete",
			Detail:               err.Error(),
		})
	}
	command := "index"
	if health {
		command = "health"
	}
	if health {
		if err := writeHealth(opts.Stdout, response, outputText, flags.Force); err != nil {
			return err
		}
		return strictIndexOutcome(command, flags.Strict, response)
	}
	if flags.Report != "" {
		if err := writeReportFile(ctx, repo, flags.Report, renderGraphReport(header, counts), flags.ForceReport); err != nil {
			return fmt.Errorf(`write graph report "%s": %w`, termsafe.Line(flags.Report), err)
		}
	}
	if outputText {
		err = writeIndexText(opts.Stdout, response, flags.Report)
	} else {
		encoder := json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout))
		encoder.SetEscapeHTML(false)
		err = encoder.Encode(response)
	}
	if err != nil {
		return err
	}
	return strictIndexOutcome(command, flags.Strict, response)
}

// A shell can merge stderr into the JSON stream with 2>&1.
func sameIndexOutput(stdout, stderr io.Writer) bool {
	out, ok := unwrapWriter(stdout).(*os.File)
	errOut, okErr := unwrapWriter(stderr).(*os.File)
	if !ok || !okErr {
		return false
	}
	a, err := out.Stat()
	b, err2 := errOut.Stat()
	return err == nil && err2 == nil && os.SameFile(a, b)
}

// Never block the checkpoint reader on a slow progress consumer. Limit
// updates to phase changes and one per second, dropping excess lines if
// the writer falls behind. Give progress its own cancellation scope so a
// full pipe cannot hold up the command's result or cancel stdout.
func indexProgressLines(ctx context.Context, w io.Writer) (func(sem.ProgressEvent), func()) {
	// Replace Run's wrapper so a stalled write only owns private scratch
	// and cannot keep using the command's stderr wrapper after we return.
	if cw, ok := w.(*contextChunkWriter); ok {
		w = cw.w
	}
	progressCtx, cancel := context.WithCancel(ctx)
	out := contextChunkWriterFor(progressCtx, w)
	events := make(chan sem.ProgressEvent, 8)
	done := make(chan struct{})
	go func() {
		defer close(done)
		for e := range events {
			_, err := fmt.Fprintf(out, "index phase=%s files=%d/%d symbols=%d relations=%d elapsed=%s%s\n",
				e.Phase, e.FilesDone, e.FilesTotal, e.Symbols, e.Relations, e.Elapsed.Round(time.Millisecond), parseETA(e))
			if err != nil {
				return
			}
		}
	}()
	var phase sem.BuildPhase
	var last time.Duration
	emit := func(e sem.ProgressEvent) {
		if phase == e.Phase && e.Elapsed-last < time.Second {
			return
		}
		phase, last = e.Phase, e.Elapsed
		select {
		case events <- e:
		default:
		}
	}
	finish := func() {
		close(events)
		// Let responsive readers receive the final phase. Bound the entire
		// drain, including any write already in progress.
		timer := time.AfterFunc(100*time.Millisecond, cancel)
		<-done
		timer.Stop()
		cancel()
	}
	return emit, finish
}

func parseETA(e sem.ProgressEvent) string {
	if e.Phase != sem.BuildPhaseParse || e.PhaseElapsed < 2*time.Second || e.FilesDone <= 0 || e.FilesDone >= e.FilesTotal {
		return ""
	}
	left := e.PhaseElapsed / time.Duration(e.FilesDone) * time.Duration(e.FilesTotal-e.FilesDone)
	return " parse_eta=" + max(time.Second, left.Round(time.Second)).String()
}

// strictIndexOutcome is the --strict verdict on a graph that has already been
// built, cached and reported: any file the graph tried and failed to analyze,
// or a health status other than "ok", is a structural failure. Intentional
// skips (oversized or minified files the graph chose not to open) are not.
func strictIndexOutcome(command string, strict bool, response indexResponse) error {
	if !strict {
		return nil
	}
	failed := make(map[string]bool)
	for _, failure := range response.PartialFailures {
		if !sem.IsIntentionalSkip(failure.Code) {
			failed[failure.FilePath] = true
		}
	}
	status := response.Completeness.Health.Status
	if len(failed) == 0 && (status == "" || status == "ok") {
		return nil
	}
	if status == "" {
		status = "unknown"
	}
	because := ""
	if reason := sem.GraphHealthReason(response.Completeness.Health, response.Counts); reason != "" {
		because = "; health is " + status + " because " + reason
	}
	return &ResultError{Code: ExitIncomplete, Reason: termsafe.Line(fmt.Sprintf(
		"%s --strict: graph health is %s; %d file(s) not fully analyzed (the partial graph was cached and reported)%s",
		command, status, len(failed), because))}
}

// indexTextPartialFailures caps how many unparsed files the summary names before it defers the rest
// to --format json. A tree with a broken toolchain can produce thousands; the first few identify the
// pattern, and a summary longer than the terminal is not a summary.
const indexTextPartialFailures = 5

// writeIndexText renders the human-facing summary shown when index runs at a
// terminal. It reads the same indexResponse the JSON contract carries, so the
// two never diverge.
func writeIndexText(w io.Writer, r indexResponse, reportPath string) error {
	commit := r.Commit
	if len(commit) > 12 {
		commit = commit[:12]
	}
	fmt.Fprintf(w, "Indexed %s", r.RepoRoot)
	if commit != "" {
		fmt.Fprintf(w, " @ %s", commit)
	}
	fmt.Fprintf(w, " (%s profile)\n", r.Profile)

	if r.IndexCacheHit {
		fmt.Fprintf(w, "  cache hit — reused in %s\n", time.Duration(r.IndexLatencyMS)*time.Millisecond)
	} else {
		fmt.Fprintf(w, "  built in %s\n", time.Duration(r.IndexLatencyMS)*time.Millisecond)
	}

	t := r.PhaseTimings
	fmt.Fprintf(w, "  extraction %.2f ms · resolution %.2f ms · serialization %.2f ms · store publication %.2f ms\n", t.Extraction, t.Resolution, t.Serialization, t.StorePublication)
	fmt.Fprintf(w, "  %s files resolved (full resolution fallback: %t)\n", humanInt(int64(r.FilesResolved)), r.ResolutionFallback)
	fmt.Fprintf(w, "  %s files reused\n", humanInt(int64(r.FilesReused)))
	if s := r.Store; s.Mode != "" {
		fmt.Fprintf(w, "  store %s · %d records written · %d kept · %d deleted\n", s.Mode, s.Written, s.Kept, s.Deleted)
		if s.Reason != "" {
			fmt.Fprintf(w, "    %s\n", termsafe.Line(s.Reason))
		}
	}
	shownMisses := min(len(r.FilesNotReused), indexTextPartialFailures)
	for _, miss := range r.FilesNotReused[:shownMisses] {
		fmt.Fprintf(w, "    %s (%s)\n", termsafe.Line(miss.Path), termsafe.Line(miss.Reason))
	}
	if remaining := len(r.FilesNotReused) - shownMisses; remaining > 0 {
		fmt.Fprintf(w, "    … %d more — run with --format json for every path and reason\n", remaining)
	}
	c := r.Counts
	fmt.Fprintf(w, "  %s of %s files parsed · %s symbols · %s relations\n",
		humanInt(int64(c.ParsedFiles)), humanInt(int64(c.Files)),
		humanInt(int64(c.Symbols)), humanInt(int64(c.Relations)))

	level := c.CompletenessLevel
	if level == "" {
		level = "unknown"
	}
	fmt.Fprintf(w, "  completeness: %s\n", level)

	if n := len(r.Warnings); n > 0 {
		fmt.Fprintf(w, "  ⚠️  %d warning(s) — run with --format json for detail\n", n)
		// A run warning explains this run's timing or what it stored (sem.IsRunWarning), so it is
		// named on its own line rather than left behind the count.
		for _, warning := range r.Warnings {
			if sem.IsRunWarning(warning.Code) {
				fmt.Fprintf(w, "      %s\n", termsafe.Line(warning.Code))
			}
		}
	}
	// Partial failures are NAMED, not counted. They are the files the graph could not parse, so they
	// are the reason a completeness claim above them is smaller than it looks — and this rendering
	// dropped them entirely, which meant a terminal `index` over a tree full of E_PARSE_ERROR printed
	// a clean summary and the machine-readable partial_failures list was the only place the loss
	// survived. Pointing at --format json is the right answer for a warning and the wrong one here:
	// the file is the actionable part and it belongs on the line.
	if n := len(r.PartialFailures); n > 0 {
		fmt.Fprintf(w, "  ⚠️  %d file(s) not fully analyzed:\n", n)
		shown := r.PartialFailures
		if len(shown) > indexTextPartialFailures {
			shown = shown[:indexTextPartialFailures]
		}
		for _, failure := range shown {
			// termsafe.Line, because file_path is a Git pathname and this writer is not wrapped: a
			// newline in it would forge a line of this summary.
			label := termsafe.Line(failure.FilePath)
			if label == "" {
				label = "(repository)"
			}
			code := termsafe.Line(failure.Code)
			if code == "" {
				code = "unknown"
			}
			fmt.Fprintf(w, "      %s (%s)\n", label, code)
		}
		if remaining := n - len(shown); remaining > 0 {
			fmt.Fprintf(w, "      %d more — run with --format json for the rest\n", remaining)
		}
	}
	if n := r.SkippedPaths.Total; n > 0 {
		fmt.Fprintf(w, "  %d path(s) skipped%s:\n", n, skipReasonCounts(r.SkippedPaths))
		shown := r.SkippedPaths.Paths
		if len(shown) > indexTextPartialFailures {
			shown = shown[:indexTextPartialFailures]
		}
		for _, skipped := range shown {
			fmt.Fprintf(w, "      %s (%s)\n", termsafe.Line(skipped.Path), termsafe.Line(skipped.Reason))
		}
		if remaining := n - len(shown); remaining > 0 {
			fmt.Fprintf(w, "      %d more — run with --format json for the rest\n", remaining)
		}
	}
	if reportPath != "" {
		fmt.Fprintf(w, "  report written to %s\n", reportPath)
	}
	return nil
}

// Execution and preflight enforce the report dependency together.
// At the flag level --force-report is a boolean switch that takes no value.
func parseIndexCommandArgs(args []string) (indexFlags, []string, error) {
	flags, rest, err := parseIndexFlags(args)
	if err != nil {
		return flags, nil, err
	}
	if flags.ForceReport && flags.Report == "" {
		return flags, nil, errors.New("--force-report requires --report")
	}
	return flags, rest, nil
}

func parseIndexFlags(args []string) (indexFlags, []string, error) {
	flags := indexFlags{Profile: "full"}
	var rest []string
	for index := 0; index < len(args); index++ {
		switch args[index] {
		case "--workers":
			var err error
			flags.Workers, index, err = workerFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
		case "--repo":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Repo, index = value, next
		case "--profile":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Profile, index = value, next
		case "--cache-dir":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.CacheDir, index = value, next
		case "--report":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Report, index = value, next
		case "--ignore-file":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.IgnoreFiles, index = append(flags.IgnoreFiles, value), next
		case "--submodules", "--nested-repo":
			next, err := flags.parseCheckout(args, index)
			if err != nil {
				return flags, nil, err
			}
			index = next
		case "--include-file":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.IncludeFiles, index = append(flags.IncludeFiles, value), next
		case "--format":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Format, index = value, next
		case "--force":
			flags.Force = true
		case "--force-report":
			flags.ForceReport = true
		case "--strict":
			flags.Strict = true
		case "--head", "--no-network":
			// Indexing is always local-only and always targets committed HEAD.
		case "--worktree":
			return flags, nil, errors.New("index is HEAD-only; --worktree is not supported")
		default:
			rest = append(rest, args[index])
		}
	}
	return flags, rest, nil
}
