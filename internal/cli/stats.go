package cli

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"math"
	"math/bits"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// stats answers the question users actually ask about a code graph: "did this save me
// anything?". It is a local, read-only report over the coding-agent session transcripts that
// already exist on disk for Claude Code, Codex, Cursor and Devin. Nothing is
// uploaded; the only thing written is a per-file memo under the cache directory, which --no-cache
// turns off.
//
// The DEFAULT output is one line: a signed, explicitly counterfactual context model.
// --verbose restores the full report (per-verb/per-kind tables, usage and model text), and
// --format json is a machine contract whose shape only ever grows.

// savingsModelShort/savingsModelText document the counterfactual. Both the text and the JSON
// output carry it verbatim so the number is never quoted without its assumption.
const savingsModelShort = "unvalidated 1:1 substitution assumption using same-session result bytes; not measured savings"

const savingsModelText = "Model (assumption, not a measurement): assume each observed graph locate " +
	"result replaces one exploration result at that session's average exploration bytes/result. " +
	"Subtract observed graph locate bytes and sum signed results, including losses, across sessions " +
	"with both result types. Positive means fewer bytes under this unvalidated 1:1 substitution " +
	"assumption; negative means more. Convert bytes to estimated tokens using the rough 4 bytes = 1 " +
	"token approximation. Unmatched queries, transformed or truncated outputs, and task quality " +
	"are not controlled. Transcripts cannot establish what would have been read instead or causal " +
	"billed-token savings. Legacy JSON savings fields retain their positive-only floor for " +
	"compatibility; the status line shows modeled_balance_est_tokens and gross_covered_est_tokens, " +
	"and the stats headline uses observed follow-up rates instead of this assumption."

// bytesPerToken is the standard rough transcript-accounting conversion. Tool results are raw
// text, so token counts are not recorded per call anywhere; 4 bytes/token is the usual
// approximation and is stated in the output. Actual ratios depend on the content and tokenizer.
const bytesPerToken = 4

// followUpModelText documents the headline. Carried verbatim in JSON and --verbose.
const followUpModelText = "Observed follow-up (an observational proxy, not a measurement of calls avoided): " +
	"each graph locate result (query/search/neighbors/impact) is classified by the next K tool calls the agent " +
	"issued AFTER that result was delivered, in the same transcript. ERROR: the result was an error. INELIGIBLE: " +
	"it was empty or named no file. RE-QUERY: another graph lookup, Grep, Glob or shell search came first. " +
	"FOLLOW-UP READ: the agent first read a file whose path overlaps one the result named (overlapping lines, a " +
	"different region, or unknown span - unknown when a span is not known or the file was edited in between - " +
	"or shared, when the same read was span-attributed to another result). " +
	"CENSORED: the transcript ended before K calls and nothing qualified. NO FOLLOW-UP: K calls were observed " +
	"and none qualified. Absence of a follow-up is not an observed avoided call: the task may have ended, " +
	"failed, changed direction or used another source. The modeled balance ASSUMES each no-follow-up result " +
	"replaced one exploration result priced at that session's average exploration bytes/result, subtracts " +
	"every locate result's bytes (errors, censored and ineligible included), sums signed results over sessions " +
	"with both result types and converts at ~4 bytes/token; it is not measured savings. Limits: path overlap " +
	"is a suffix match on extension-bearing paths (extensionless files are missed; a same-named file at a " +
	"matching suffix can match; only result rows name a file, never coverage diagnostics, VERIFY or prose, and " +
	"\"No search results.\" names nothing); delivered line spans are known only when the whole output parsed " +
	"as a search response; one read is span-attributed to one result (the latest delivered) and is a shared " +
	"read for any other result naming that file; work delegated to a subagent is not in the caller's window."

// substitutionRatio is how many exploration calls one graph locate call is assumed to displace.
// This is an unvalidated counterfactual, not an empirical coefficient for these transcripts.
const substitutionRatio = 1

// graphLocateVerbs are the verbs whose whole purpose is to replace exploration, and therefore
// the only ones credited with savings. Bulk/ingest verbs (snapshot, edges, symbols) and
// change verbs (diff, analyze) replace nothing a human would have read whole.
var graphLocateVerbs = map[string]bool{
	"query":     true,
	"search":    true,
	"neighbors": true,
	"impact":    true,
}

// graphVerbs is the closed set of verbs the plugin dispatches. Matching against it (rather
// than "any word after entire-graph") is what stops a path argument from being read as an
// invocation — e.g. `find /repos/entire-graph -path '*.go'` is exploration, not a graph call.
//
// It MUST list every command in the dispatch switch. A verb missing here is not merely
// uncounted: it falls through BOTH classifications, counting as neither a graph call nor an
// exploration call, so real usage of it is invisible in every report and in the status-line
// badge. That is how def, explain, verify, health and snapshot-query — all shipped, all in
// `entire graph help` — went unmeasured while adoption was being diagnosed from these numbers.
// The drift is the defect, so TestGraphVerbsCoverEveryCommand fails the build on the next one
// rather than trusting this list to be maintained by hand.
var graphVerbs = map[string]bool{
	"query": true, "search": true, "context": true, "store": true, "neighbors": true, "impact": true, "diff": true, "commit": true,
	"checkpoint": true, "analyze": true, "doctor": true, "cache": true, "capabilities": true,
	"snapshot": true, "snapshot-query": true, "symbols": true, "edges": true, "index": true,
	"stats": true, "statusline": true, "def": true, "explain": true, "health": true, "risk": true,
	"agent-guide": true, "setup": true, "hook": true, "version": true, "help": true,
	"file": true, "path": true, "entry-points": true, "cycles": true, "check-imports": true, "relation-diff": true,
}

// semGraphVerbs are the `entire sem` subcommands that answer the same structural question the
// graph does. They are a subset of graphVerbs (TestSemGraphVerbsAreIndexable), so a sem call lands
// in graph_calls_by_verb under a name the rest of the report already indexes.
var semGraphVerbs = map[string]bool{"edges": true, "symbols": true}

// bashExploreCommands are the shell tools the graph is meant to displace. Matched as the command
// word of a pipeline's LEADING stage — see isExploringShellCommand.
var bashExploreCommands = map[string]bool{
	"grep": true, "egrep": true, "fgrep": true, "rg": true, "ag": true, "ack": true,
	"find": true, "cat": true, "head": true, "tail": true, "sed": true, "awk": true,
	"less": true, "more": true,
}

// commandPrefixes are wrappers that precede the real command word (`rtk grep ...`,
// `sudo find ...`, `xargs cat`). Skipped when identifying a segment's command.
var commandPrefixes = map[string]bool{
	"rtk": true, "sudo": true, "command": true, "time": true, "nice": true, "xargs": true, "env": true,
}

const (
	kindReadRange = "Read (line range)"
	kindReadWhole = "Read (whole file)"
	kindGrep      = "Grep"
	kindGlob      = "Glob"
	kindBash      = "Bash grep/find/read"
)

// explorationKindOrder fixes report ordering so runs are diffable.
var explorationKindOrder = []string{kindReadWhole, kindReadRange, kindGrep, kindGlob, kindBash}

type statsFlags struct {
	Repo        string
	Since       string
	Format      string
	SessionsDir string
	Transcript  string
	CacheDir    string
	NoCache     bool
	Verbose     bool
}

type statsCount struct {
	Name           string `json:"name"`
	Calls          int    `json:"calls"`
	ReturnedBytes  int64  `json:"returned_bytes"`
	ReturnedTokens int64  `json:"returned_est_tokens"`
}

type statsTokens struct {
	Input      int64 `json:"input_tokens"`
	CacheWrite int64 `json:"cache_creation_input_tokens"`
	CacheRead  int64 `json:"cache_read_input_tokens"`
	Output     int64 `json:"output_tokens"`
	Total      int64 `json:"total_tokens"`
}

func maxStatsTokens(a, b statsTokens) statsTokens {
	return statsTokens{
		Input:      max(a.Input, b.Input),
		CacheWrite: max(a.CacheWrite, b.CacheWrite),
		CacheRead:  max(a.CacheRead, b.CacheRead),
		Output:     max(a.Output, b.Output),
	}
}

func (t *statsTokens) add(other statsTokens) {
	t.Input += other.Input
	t.CacheWrite += other.CacheWrite
	t.CacheRead += other.CacheRead
	t.Output += other.Output
	t.Total += other.Total
}

const (
	hostClaude = "claude"
	hostCodex  = "codex"
	hostCursor = "cursor"
	hostDevin  = "devin"
)

// Host counts use the same filtered, de-duplicated sessions as the report.
type statsHostCounts struct {
	Sessions                 int         `json:"sessions"`
	GraphCalls               int         `json:"graph_calls"`
	ExplorationCalls         int         `json:"exploration_calls"`
	GraphReturnedBytes       int64       `json:"graph_returned_bytes"`
	ExplorationReturnedBytes int64       `json:"exploration_returned_bytes"`
	SessionTokens            statsTokens `json:"session_tokens"`
}

// statsResponse is a machine contract: fields are only ever ADDED, never removed or renamed.
// The status line reads modeled_balance_est_tokens, gross_covered_est_tokens and comparison
// availability.
type statsResponse struct {
	FormatVersion             int          `json:"format_version"`
	Provider                  string       `json:"provider"`
	RepoRoot                  string       `json:"repo_root"`
	SessionsDir               string       `json:"sessions_dir"`
	CodexSessionsDir          string       `json:"codex_sessions_dir,omitempty"`
	CursorSessionsDir         string       `json:"cursor_sessions_dir,omitempty"`
	CursorSessionsDirMissing  bool         `json:"cursor_sessions_dir_missing,omitempty"`
	DevinSessionsDir          string       `json:"devin_sessions_dir,omitempty"`
	DevinStoresUnreadable     []string     `json:"devin_stores_unreadable,omitempty"`
	OversizedCodexTranscripts int          `json:"oversized_codex_transcripts_skipped"`
	UnconfirmedBatches        int          `json:"unconfirmed_batches"`
	IncompleteCalls           int          `json:"incomplete_calls"`
	ConflictingSnapshots      int          `json:"conflicting_snapshots"`
	OrphanResults             int          `json:"orphan_results"`
	PartialReturnedBytes      int64        `json:"partial_returned_bytes"`
	AmbiguousCalls            int          `json:"ambiguous_calls"`
	UnattributedReturnedBytes int64        `json:"unattributed_returned_bytes"`
	SessionsDirFound          bool         `json:"sessions_dir_found"`
	Since                     string       `json:"since"`
	WindowStart               string       `json:"window_start"`
	WindowEnd                 string       `json:"window_end"`
	Sessions                  int          `json:"sessions"`
	Transcripts               int          `json:"transcripts"`
	MalformedLinesSkipped     int          `json:"malformed_lines_skipped"`
	GraphCalls                int          `json:"graph_calls"`
	ExplorationCalls          int          `json:"exploration_calls"`
	SessionsWithLocate        int          `json:"sessions_with_locate"`
	GraphFirstSessions        int          `json:"graph_first_sessions"`
	GraphFirstRate            float64      `json:"graph_first_rate"`
	GraphByVerb               []statsCount `json:"graph_calls_by_verb"`
	ExplorationByKind         []statsCount `json:"exploration_by_kind"`
	GraphReturnedBytes        int64        `json:"graph_returned_bytes"`
	GraphReturnedTokens       int64        `json:"graph_returned_est_tokens"`
	ExplorationReturnedBytes  int64        `json:"exploration_returned_bytes"`
	ExplorationReturnedTokens int64        `json:"exploration_returned_est_tokens"`
	SessionTokens             statsTokens  `json:"session_tokens"`
	EstimatedSavingsBytes     int64        `json:"estimated_savings_bytes"`
	EstimatedSavingsTokens    int64        `json:"estimated_savings_est_tokens"`
	EstimatedSavingsPct       float64      `json:"estimated_savings_pct_of_session_tokens"`
	CreditedGraphCalls        int          `json:"credited_graph_calls"`
	// MedianTrackedFileBytes is RETIRED and always 0. The savings model no longer prices a
	// counterfactual from the repository's median tracked-file size, so nothing computes it —
	// but the key stays in the contract, because removing a key is the one change a consumer
	// cannot absorb.
	MedianTrackedFileBytes int64  `json:"median_tracked_file_bytes"`
	SavingsModel           string `json:"savings_model"`

	// --- added fields; older consumers ignore them --------------------------------------

	// TranscriptsConsidered is every `*.jsonl` found in scope; Transcripts is how many were
	// actually opened after the --since window pruned the rest by file mtime.
	TranscriptsConsidered int `json:"transcripts_considered"`
	// TranscriptsFromCache is how many of Transcripts were served from the per-file memo
	// instead of being re-parsed.
	TranscriptsFromCache int `json:"transcripts_from_cache"`
	// GraphLocateCalls / GraphLocateReturnedBytes are the search+neighbors+impact subset —
	// the only calls the savings model prices. CreditedGraphCalls is the subset of those whose
	// tool_result was actually observed, which is what the per-call price divides by.
	GraphLocateCalls         int     `json:"graph_locate_calls"`
	GraphLocateReturnedBytes int64   `json:"graph_locate_returned_bytes"`
	GraphBytesPerLocateCall  float64 `json:"graph_bytes_per_locate_call"`
	ExplorationBytesPerCall  float64 `json:"exploration_bytes_per_call"`
	// SessionsWithPositiveSavings counts positive modeled results, not verified task savings.
	SessionsWithPositiveSavings int     `json:"sessions_with_positive_savings"`
	SubstitutionRatio           float64 `json:"substitution_ratio"`
	// EstimatedSavingsBytesUnfloored / EstimatedSavingsTokensUnfloored are the SAME model with the
	// per-session floor removed, so a session that cost more than it saved subtracts instead of
	// contributing 0. EstimatedSavingsBytes sums max(0, saved) per session, which keeps every win
	// and discards every loss — a positive bias, and the only direct sign bias in this report.
	//
	// The floored fields remain for compatibility. Human output uses the signed model and
	// SessionsWithSavingsComparison to distinguish zero from an unavailable comparison.
	EstimatedSavingsBytesUnfloored  int64 `json:"estimated_savings_bytes_unfloored"`
	EstimatedSavingsTokensUnfloored int64 `json:"estimated_savings_est_tokens_unfloored"`
	// SessionsWithSavingsComparison counts sessions containing at least one observed graph
	// locate result and one observed exploration result. Availability is not causal validity.
	SessionsWithSavingsComparison int `json:"sessions_with_savings_comparison"`

	// --- observed follow-up (replaces the assumed 1:1 substitution in the headline) ----------
	//
	// Go field names DisplacementWindowCalls, GraphLocateDisplaced, GraphLocateReadAnyway and
	// ObservedNet* are kept stable because an independently authored review fixture
	// (stats_observed_independent_review_test.go) binds to them. Their JSON keys and every human
	// label use the observational names: no_follow_up, follow_up_read, modeled_balance.

	// DisplacementWindowCalls is K: how many tool calls issued after a locate result's delivery are
	// inspected to classify it.
	DisplacementWindowCalls int `json:"follow_up_window_calls"`
	// The GraphLocate* class counts partition the observed locate results (CreditedGraphCalls)
	// over EVERY session in the window; each *Rate divides by that same total. FollowUpRead is the
	// sum of its four sub-buckets: three span buckets (each read counted once) plus shared reads.
	GraphLocateDisplaced           int     `json:"graph_locate_no_follow_up"`
	GraphLocateRequery             int     `json:"graph_locate_requery"`
	GraphLocateReadAnyway          int     `json:"graph_locate_follow_up_read"`
	GraphLocateReadOverlapping     int     `json:"graph_locate_follow_up_read_overlapping"`
	GraphLocateReadDifferentRegion int     `json:"graph_locate_follow_up_read_different_region"`
	GraphLocateReadUnknownSpan     int     `json:"graph_locate_follow_up_read_unknown_span"`
	GraphLocateReadShared          int     `json:"graph_locate_follow_up_read_shared"`
	GraphLocateCensored            int     `json:"graph_locate_censored"`
	GraphLocateError               int     `json:"graph_locate_error"`
	GraphLocateIneligible          int     `json:"graph_locate_ineligible"`
	NoFollowUpRate                 float64 `json:"no_follow_up_rate"`
	RequeryRate                    float64 `json:"requery_rate"`
	FollowUpReadRate               float64 `json:"follow_up_read_rate"`
	CensoredRate                   float64 `json:"censored_rate"`
	ErrorRate                      float64 `json:"error_rate"`
	IneligibleRate                 float64 `json:"ineligible_rate"`
	// ObservedNetBytes credits only NO FOLLOW-UP results at the session's average exploration
	// price (an assumption) and subtracts every locate result's bytes. Signed, summed over the
	// comparison population (SessionsWithSavingsComparison), unavailable when that is 0.
	// ModeledBalanceCreditedResults is how many no-follow-up results that population credited.
	ObservedNetBytes              int64  `json:"modeled_balance_bytes"`
	ObservedNetTokens             int64  `json:"modeled_balance_est_tokens"`
	ModeledBalanceCreditedResults int    `json:"modeled_balance_credited_results"`
	ComparableGraphLocateResults  int    `json:"comparable_graph_locate_results"`
	FollowUpModel                 string `json:"follow_up_model"`

	// GrossCoveredBytes is the sum over successful graph locate results of max(0, size of the
	// distinct existing files the result names - the result's own bytes). Never negative per
	// result. It is a gross figure: it assumes nothing about what the agent would have read.
	GrossCoveredBytes     int64 `json:"gross_covered_bytes"`
	GrossCoveredEstTokens int64 `json:"gross_covered_est_tokens"` // bytes / 4

	ByHost map[string]*statsHostCounts `json:"by_host"`
}

func runStats(ctx context.Context, opts Options, args []string) error {
	flags, rest, err := parseStatsFlags(args)
	if err != nil {
		return err
	}
	if len(rest) != 0 {
		return unexpectedArgumentsError("stats", opts.Version, rest)
	}
	switch flags.Format {
	case "text", "json":
	default:
		return fmt.Errorf("stats --format must be text or json, got %q", flags.Format)
	}
	if flags.Transcript != "" && flags.SessionsDir != "" {
		return fmt.Errorf("stats --transcript and --sessions-dir are mutually exclusive")
	}
	window, err := parseSince(flags.Since)
	if err != nil {
		return err
	}

	// --transcript and --sessions-dir need no repository, so a failure to
	// discover one is tolerated with them; a failure of a chosen path is not.
	repo, repoErr := resolveRepo(ctx, opts.Env, flags.Repo)
	if repoErr != nil && (chosenRepo(opts.Env, flags.Repo) != "" || flags.SessionsDir == "" && flags.Transcript == "") {
		return repoErr
	}
	if repo != "" {
		if abs, err := filepath.Abs(repo); err == nil {
			repo = abs
		}
	}

	sessionsDir := flags.SessionsDir
	found := true
	switch {
	case flags.Transcript != "":
		// Single-session scope: the caller already knows exactly which transcript it wants
		// (a status line rendering the live session, say). Reported as sessions_dir so the
		// JSON shape stays identical.
		sessionsDir = flags.Transcript
		if info, err := os.Stat(sessionsDir); err != nil || !info.Mode().IsRegular() {
			found = false
		}
	case sessionsDir == "":
		sessionsDir, found = resolveSessionsDir(repo)
	default:
		if info, err := os.Stat(sessionsDir); err != nil || !info.IsDir() {
			found = false
		}
	}

	report := statsResponse{
		FormatVersion:     1,
		Provider:          sem.ProviderName,
		RepoRoot:          repo,
		SessionsDir:       sessionsDir,
		SessionsDirFound:  found,
		Since:             flags.Since,
		SavingsModel:      savingsModelText,
		SubstitutionRatio: substitutionRatio,
		// K is reported even when nothing was classified, so a reader can always see the window.
		DisplacementWindowCalls: followUpWindow,
		FollowUpModel:           followUpModelText,
		// non-nil so JSON never emits null for the tables
		GraphByVerb:       []statsCount{},
		ExplorationByKind: []statsCount{},
		ByHost:            map[string]*statsHostCounts{},
	}

	// ONE clock reading drives both halves of the window, so the mtime prune and the
	// record filter can never disagree about where the boundary sits.
	cutoff := time.Time{}
	if window > 0 {
		cutoff = time.Now().Add(-window)
	}
	files, pruned, codexRoot, err := statsTranscripts(flags, &report, cutoff)
	if codexRoot != nil {
		defer codexRoot.Close()
	}
	if err != nil {
		return err
	}
	var devin []devinSession
	if flags.SessionsDir == "" && flags.Transcript == "" {
		devin = devinSessions(ctx, repo, cutoff, &report)
		if len(devin) > 0 && !report.SessionsDirFound {
			report.SessionsDir, report.SessionsDirFound = report.DevinSessionsDir, true
		}
	}
	if report.SessionsDirFound {
		collector := newStatsCollector()
		collector.singleTranscript = flags.Transcript
		collector.cache = openStatsCache(statsCacheDir(flags, opts.Env), sessionsDir, opts.Version, files)
		collector.pruned = pruned
		collector.run(ctx, files, cutoff)
		collector.addDevin(ctx, devin, cutoff, &report)
		if err := ctx.Err(); err != nil {
			return err
		}
		collector.finish(&report, cutoff)
		if flags.Transcript != "" && report.OversizedCodexTranscripts > 0 {
			return fmt.Errorf("Codex rollout exceeds the %d MiB stats limit. Select a smaller transcript with --transcript", codexRolloutLimit>>20)
		}
	}

	if flags.Format == "json" {
		encoder := json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout))
		encoder.SetEscapeHTML(false)
		return encoder.Encode(report)
	}
	if flags.Verbose {
		writeStatsText(opts.Stdout, report)
		return nil
	}
	writeStatsSummary(opts.Stdout, report)
	return nil
}

func parseStatsFlags(args []string) (statsFlags, []string, error) {
	flags := statsFlags{Since: "30d", Format: "text"}
	var rest []string
	for index := 0; index < len(args); index++ {
		switch args[index] {
		case "--repo":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Repo, index = value, next
		case "--since":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Since, index = value, next
		case "--format":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Format, index = value, next
		case "--sessions-dir":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.SessionsDir, index = value, next
		case "--transcript":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.Transcript, index = value, next
		case "--cache-dir":
			value, next, err := searchFlagValue(args, index)
			if err != nil {
				return flags, nil, err
			}
			flags.CacheDir, index = value, next
		case "--no-cache":
			flags.NoCache = true
		case "--verbose":
			flags.Verbose = true
		default:
			rest = append(rest, args[index])
		}
	}
	return flags, rest, nil
}

// parseSince returns the lookback window. A zero duration means "all history".
func parseSince(value string) (time.Duration, error) {
	trimmed := strings.TrimSpace(strings.ToLower(value))
	if trimmed == "" || trimmed == "all" {
		return 0, nil
	}
	unit := trimmed[len(trimmed)-1]
	var scale time.Duration
	switch unit {
	case 'h':
		scale = time.Hour
	case 'd':
		scale = 24 * time.Hour
	case 'w':
		scale = 7 * 24 * time.Hour
	default:
		return 0, fmt.Errorf("stats --since must be all or <n>h|<n>d|<n>w, got %q", value)
	}
	amount, err := strconv.Atoi(trimmed[:len(trimmed)-1])
	if err != nil || amount <= 0 {
		return 0, fmt.Errorf("stats --since must be all or <n>h|<n>d|<n>w, got %q", value)
	}
	return time.Duration(amount) * scale, nil
}

// resolveSessionsDir maps a repo path to the Claude Code transcript directory under
// <claudeConfigDir>/projects (CLAUDE_CONFIG_DIR when set, else ~/.claude). Claude Code
// slugifies the absolute project path into a single directory name; historically that is a
// straight `/` -> `-` substitution, but non-alphanumerics are also folded, so both candidates
// are probed and the first that exists wins.
func resolveSessionsDir(repo string) (string, bool) {
	configDir := claudeConfigDir()
	if configDir == "" || repo == "" {
		return "", false
	}
	root := filepath.Join(configDir, "projects")
	for _, slug := range sessionSlugCandidates(repo) {
		candidate := filepath.Join(root, slug)
		if info, err := os.Stat(candidate); err == nil && info.IsDir() {
			return candidate, true
		}
	}
	return filepath.Join(root, sessionSlugCandidates(repo)[0]), false
}

func sessionSlugCandidates(repo string) []string {
	slashOnly := strings.ReplaceAll(repo, string(filepath.Separator), "-")
	folded := []rune(slashOnly)
	for i, r := range folded {
		if !(r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9') {
			folded[i] = '-'
		}
	}
	candidates := []string{string(folded)}
	if slashOnly != string(folded) {
		candidates = append(candidates, slashOnly)
	}
	return candidates
}

// --- transcript model -------------------------------------------------------------------

type transcriptRecord struct {
	Type        string          `json:"type"`
	Role        string          `json:"role"`
	Subtype     string          `json:"subtype"`
	CallID      string          `json:"call_id"`
	ToolCall    json.RawMessage `json:"tool_call"`
	TimestampMS int64           `json:"timestamp_ms"`
	Timestamp   string          `json:"timestamp"`
	// Cwd is the directory the agent ran the record's tool calls in.
	Cwd     string `json:"cwd"`
	Message struct {
		ID      string          `json:"id"`
		Content json.RawMessage `json:"content"`
		Usage   *struct {
			InputTokens     int64 `json:"input_tokens"`
			CacheCreationIn int64 `json:"cache_creation_input_tokens"`
			CacheReadIn     int64 `json:"cache_read_input_tokens"`
			OutputTokens    int64 `json:"output_tokens"`
		} `json:"usage"`
	} `json:"message"`
}

type contentBlock struct {
	Type      string          `json:"type"`
	ID        string          `json:"id"`
	Name      string          `json:"name"`
	Input     map[string]any  `json:"input"`
	ToolUseID string          `json:"tool_use_id"`
	Content   json.RawMessage `json:"content"`
	Text      string          `json:"text"`
	// IsError is set on a tool_result the tool reported as failed.
	IsError bool `json:"is_error"`
}

// --- one transcript file's contribution -------------------------------------------------

// summaryCall is one tool call: which bucket it fell in, and — once its tool_result was seen —
// how many bytes it pulled into context. The API-assigned tool_use id is kept because it is the
// only thing that makes the SAME call identifiable when it appears in two transcripts.
type summaryCall struct {
	ID        string `json:"i,omitempty"`
	Verb      string `json:"v,omitempty"`
	Kind      string `json:"k,omitempty"`
	Bytes     int64  `json:"b,omitempty"`
	HasResult bool   `json:"r,omitempty"`
	// Disp is the observed follow-up class (followUp* codes) of a graph locate call with a
	// result; empty otherwise.
	Disp string `json:"d,omitempty"`
	// Unsplit batch output and incomplete output never enter either model.
	Ambiguous    bool  `json:"a,omitempty"`
	Unattributed int64 `json:"u,omitempty"`
	Partial      int64 `json:"h,omitempty"`
	Conflict     bool  `json:"c,omitempty"`
	// Paths are the normalized files a successful (non-error) locate result names, nil when the
	// directory the call ran in is unknown (graphCallRootFromCommand), and Root is the directory
	// that call resolved them against: its own --repo (absolute against the record's cwd, or the
	// directory a leading cd moved to), else that directory, else empty for the report's --repo.
	// Top is set when the call passed no --repo: the graph then resolved the checkout containing
	// Root, so the sizer walks up to it. Only names are kept: the checkout root and file sizes are
	// filesystem facts read at report time, never stored in this memo, which is keyed on the
	// transcript alone.
	Paths []string `json:"p,omitempty"`
	Root  string   `json:"o,omitempty"`
	Top   bool     `json:"t,omitempty"`
}

// summaryUsage is one assistant message's billed usage, kept per message.id so the same message
// appearing in two transcripts of one session is billed once.
type summaryUsage struct {
	ID     string      `json:"i"`
	Tokens statsTokens `json:"t"`
}

// fileSummary is EVERYTHING one transcript file contributes to the report, and the unit the
// per-file memo caches. Sessions are assembled only from summaries, so the cached path and the
// freshly-parsed path run identical merge code and cannot drift.
//
// Calls and usage are kept per identity rather than pre-aggregated, because aggregates cannot be
// deduplicated afterwards. Claude Code replays a forked subagent's history into the new
// transcript, so ONE tool call really does appear in several of a session's files: measured at
// 215 tool_use ids and 168 usage-bearing message ids across 3,316 real transcripts. Aggregating
// per file and summing would bill every one of those twice.
type fileSummary struct {
	Cursor bool `json:"cursor,omitempty"`
	// Unconfirmed maps conditional-only batch IDs to delivered bytes.
	Unconfirmed map[string]int64 `json:"unconfirmed,omitempty"`
	// Exact delivery IDs let a matched copy resolve the same orphan in an excerpt.
	Deliveries map[string]codexDelivery `json:"deliveries,omitempty"`
	// Codex replays can be prefixes of a longer rollout of the same session.
	CodexEvents   int            `json:"codex_events,omitempty"`
	CodexUsage    statsTokens    `json:"codex_usage,omitzero"`
	Malformed     int            `json:"malformed,omitempty"`
	FirstUnixNano int64          `json:"first,omitempty"`
	LastUnixNano  int64          `json:"last,omitempty"`
	Calls         []summaryCall  `json:"calls,omitempty"`
	Usage         []summaryUsage `json:"usage,omitempty"`
	// Unkeyed is usage from records carrying no message id. Those cannot be deduplicated, so
	// they accumulate per record: that can only over-count, and silently dropping billed
	// tokens would be the worse failure.
	Unkeyed statsTokens `json:"unkeyed,omitempty"`
}

// fileScanner turns one transcript into one fileSummary. The status line checkpoints
// its exported fields between lines (transcriptCheckpoint) and resumes them later.
// No map or slice is omitempty, since nil and empty differ for a timeline entry's Delivered.
type fileScanner struct {
	// Only set during a windowed rescan. Checkpoints always cover the full file.
	window   *statsWindow
	Summary  fileSummary     `json:"summary"`
	Pending  map[string]int  `json:"pending"` // tool_use id -> index into Summary.Calls
	SeenUse  map[string]bool `json:"seen_use"`
	UsageIdx map[string]int  `json:"usage_idx"` // message id -> index into Summary.Usage
	// Timeline is every distinct tool call in file order, for the follow-up window;
	// LocateAt maps a locate call's Summary.Calls index to its Timeline entry; Deliveries counts
	// locate results in arrival order.
	Timeline   []timelineEntry `json:"timeline"`
	LocateAt   map[int]int     `json:"locate_at"`
	Deliveries int             `json:"deliveries"`
	// LocateRoot maps a locate call's Summary.Calls index to the root it resolved against.
	LocateRoot map[int]graphRoot `json:"locate_root"`
}

func newFileScanner() *fileScanner {
	return &fileScanner{
		Pending:    map[string]int{},
		SeenUse:    map[string]bool{},
		UsageIdx:   map[string]int{},
		LocateAt:   map[int]int{},
		LocateRoot: map[int]graphRoot{},
	}
}

func (s *fileScanner) consume(record transcriptRecord) {
	// An unsupported role must never reserve a call ID, consume a pending
	// result or contribute usage through the generic message reader.
	if record.Role != "" && record.Role != "assistant" && record.Role != "user" {
		return
	}
	cursor := record.cursorMessage()
	stream := record.cursorStream()
	if cursor || stream {
		s.Summary.Cursor = true
		if record.Timestamp == "" && record.TimestampMS > 0 {
			record.Timestamp = time.UnixMilli(record.TimestampMS).UTC().Format(time.RFC3339Nano)
		}
	}
	if cursor && record.Role == "user" {
		// A user message may deliver a result, never issue a call or bill usage.
		record.Message.Usage = nil
	}
	if ts, err := time.Parse(time.RFC3339, record.Timestamp); err == nil {
		if s.window != nil && ts.Before(s.window.cutoff) {
			if stream {
				s.window.calls[record.CallID] = true
				return
			}
			if cursor && record.Role == "user" {
				return
			}
			// Forks can replay these same IDs with newer timestamps.
			if record.Message.Usage != nil && record.Message.ID != "" {
				s.window.usage[record.Message.ID] = true
			}
			for _, block := range decodeContentBlocks(record.Message.Content) {
				if block.Type == "tool_use" && block.ID != "" {
					s.window.calls[block.ID] = true
				}
			}
			return
		}
		s.observeTimestamp(ts)
	}
	if stream {
		s.consumeCursorCall(record)
		return
	}
	if usage := record.Message.Usage; usage != nil && (s.window == nil || !s.window.usage[record.Message.ID]) {
		s.consumeUsage(record.Message.ID, statsTokens{
			Input:      usage.InputTokens,
			CacheWrite: usage.CacheCreationIn,
			CacheRead:  usage.CacheReadIn,
			Output:     usage.OutputTokens,
		})
	}
	for _, block := range decodeContentBlocks(record.Message.Content) {
		if cursor {
			if (block.Type == "tool_use" && record.Role != "assistant") || (block.Type == "tool_result" && record.Role != "user") {
				continue
			}
			normalizeCursorTool(&block)
		}
		switch block.Type {
		case "tool_use":
			s.consumeToolUse(block, record.Cwd)
		case "tool_result":
			s.consumeToolResult(block)
		}
	}
}

func (s *fileScanner) observeTimestamp(ts time.Time) {
	nanos := ts.UnixNano()
	if s.Summary.FirstUnixNano == 0 || nanos < s.Summary.FirstUnixNano {
		s.Summary.FirstUnixNano = nanos
	}
	if nanos > s.Summary.LastUnixNano {
		s.Summary.LastUnixNano = nanos
	}
}

// consumeUsage records ONE assistant message's billed usage.
//
// Claude Code does not write one transcript record per assistant message: it writes one record
// per content block (text, each tool_use, …), and every one of those records repeats the SAME
// `message.id` and the SAME `usage` block. Summing usage per RECORD therefore bills a turn once
// per block — measured at 2.3x-3.0x the true totals on real sessions. Usage is keyed by
// `message.id` instead, so a message counts exactly once however many records it spans.
//
// Last write wins: across a message's records the input/cache figures are identical while
// output_tokens is partial on the earlier records and complete on the final one (verified over
// ~7,500 usage-bearing records in ~400 transcripts: the last record was never below any earlier
// record on any field, and last-per-id reproduced the run's own `claude -p --output-format json`
// usage exactly in 250/250 benchmark sessions).
func (s *fileScanner) consumeUsage(id string, tokens statsTokens) {
	if id == "" {
		s.Summary.Unkeyed.Input += tokens.Input
		s.Summary.Unkeyed.CacheWrite += tokens.CacheWrite
		s.Summary.Unkeyed.CacheRead += tokens.CacheRead
		s.Summary.Unkeyed.Output += tokens.Output
		return
	}
	if index, ok := s.UsageIdx[id]; ok {
		s.Summary.Usage[index].Tokens = tokens
		return
	}
	s.UsageIdx[id] = len(s.Summary.Usage)
	s.Summary.Usage = append(s.Summary.Usage, summaryUsage{ID: id, Tokens: tokens})
}

func (s *fileScanner) consumeToolUse(block contentBlock, cwd string) {
	// One tool_use id is one API call. A re-serialised turn repeats the block, and counting
	// every occurrence would bill the same call twice; first occurrence wins.
	if block.ID != "" {
		if s.SeenUse[block.ID] || (s.window != nil && s.window.calls[block.ID]) {
			return
		}
		s.SeenUse[block.ID] = true
	}
	entry := timelineFromToolUse(block)
	call, ok := classifyToolUse(block)
	if !ok {
		s.Timeline = append(s.Timeline, entry)
		return
	}
	call.ID = block.ID
	s.Summary.Calls = append(s.Summary.Calls, call)
	index := len(s.Summary.Calls) - 1
	if block.ID != "" {
		s.Pending[block.ID] = index
	}
	if entry.Kind == timelineLocate {
		entry.CallIndex = index
		s.LocateAt[index] = len(s.Timeline)
		command, _ := block.Input["command"].(string)
		s.LocateRoot[index] = graphCallRootFromCommand(command, cwd)
	}
	s.Timeline = append(s.Timeline, entry)
}

// classifyToolUse puts a tool_use in the graph bucket, the exploration bucket, or neither.
func classifyToolUse(block contentBlock) (summaryCall, bool) {
	if verb, ok := graphVerbFromToolUse(block); ok {
		return summaryCall{Verb: verb}, true
	}
	if kind, ok := explorationKindFromToolUse(block); ok {
		return summaryCall{Kind: kind}, true
	}
	return summaryCall{}, false
}

func (s *fileScanner) consumeToolResult(block contentBlock) {
	if _, ok := s.Pending[block.ToolUseID]; !ok {
		return
	}
	s.deliverResult(block.ToolUseID, toolResultText(block.Content), block.IsError)
}

func (s *fileScanner) deliverResult(id, text string, isError bool) {
	index, ok := s.Pending[id]
	if !ok {
		return
	}
	// Dropping the pending entry is what stops a repeated tool_result from being billed twice
	// against the same call: the second one finds nothing pending.
	delete(s.Pending, id)
	s.Summary.Calls[index].Bytes = int64(len(text))
	s.Summary.Calls[index].HasResult = true
	if at, ok := s.LocateAt[index]; ok {
		// The follow-up window starts HERE, at delivery: calls already issued are not reactions.
		entry := &s.Timeline[at]
		failed := isError && !graphLookupOutcomeResult(text)
		entry.HasResult, entry.IsError = true, failed
		entry.DeliveredAt, entry.DeliverSeq = len(s.Timeline), s.Deliveries
		s.Deliveries++
		entry.Paths = graphOutputPaths(text)
		entry.Delivered = graphDeliveredSpans(text)
		// A call whose directory is unknown keeps no Paths, so it drops out of the gross estimate;
		// follow-up classification reads the timeline entry's own paths.
		if root := s.LocateRoot[index]; !failed && len(entry.Paths) > 0 && !root.Unknown {
			s.Summary.Calls[index].Paths = entry.Paths
			s.Summary.Calls[index].Root, s.Summary.Calls[index].Top = root.Dir, root.Top
		}
	}
}

// transcriptMaxLineBytes bounds one transcript line. Lines routinely exceed bufio's 64 KiB default
// (large tool results inline); a longer line than this ends the scan as one malformed record.
const transcriptMaxLineBytes = 16 * 1024 * 1024

func summariseTranscript(path string) (fileSummary, bool) {
	return summariseTranscriptSince(path, nil)
}

func summariseTranscriptSince(path string, window *statsWindow) (fileSummary, bool) {
	handle, err := os.Open(path) //nolint:gosec // the path comes from walking the caller's own transcript directory
	if err != nil {
		return fileSummary{}, false // skip unreadable transcripts rather than abort the report
	}
	defer func() { _ = handle.Close() }()
	scanner := newFileScanner()
	scanner.window = window
	_, tail, _ := consumeTranscriptLines(scanner, bufio.NewReaderSize(handle, 64*1024), nil)
	scanner.consumeLine(tail)
	scanner.finishFollowUp()
	return scanner.Summary, true
}

// consumeTranscriptLines feeds scanner each newline-terminated line of reader, also writing it to
// digest when digest is not nil, and returns how many bytes those lines span. tail is a last line
// with no newline yet, which Claude Code may still be writing: it is returned unconsumed. A line
// over transcriptMaxLineBytes, or a read error, counts as one malformed record and ends the scan
// (stopped, tail nil), as bufio.Scanner's error did.
func consumeTranscriptLines(scanner *fileScanner, reader *bufio.Reader, digest io.Writer) (consumed int64, tail []byte, stopped bool) {
	for {
		line, err := readTranscriptLine(reader)
		switch {
		case err == nil:
			scanner.consumeLine(line)
			if digest != nil {
				_, _ = digest.Write(line)
			}
			consumed += int64(len(line))
		case errors.Is(err, io.EOF):
			return consumed, line, false
		default:
			scanner.Summary.Malformed++
			return consumed, nil, true
		}
	}
}

// readTranscriptLine returns reader's next line with its newline. At the end of the input it
// returns what is left, possibly nothing, with io.EOF. A line over transcriptMaxLineBytes is
// bufio.ErrTooLong.
func readTranscriptLine(reader *bufio.Reader) ([]byte, error) {
	var line []byte
	for {
		chunk, err := reader.ReadSlice('\n')
		if len(line)+len(chunk) > transcriptMaxLineBytes {
			return nil, bufio.ErrTooLong
		}
		line = append(line, chunk...)
		if !errors.Is(err, bufio.ErrBufferFull) {
			return line, err
		}
	}
}

// consumeLine feeds one transcript line to the scanner. A blank line is skipped, and a line that is
// not a JSON record counts as malformed.
func (s *fileScanner) consumeLine(line []byte) {
	line = bytes.TrimSpace(line)
	if len(line) == 0 {
		return
	}
	var record transcriptRecord
	if err := json.Unmarshal(line, &record); err != nil {
		s.Summary.Malformed++
		return
	}
	s.consume(record)
}

// --- session assembly -------------------------------------------------------------------

type sessionAcc struct {
	host                string
	codexUsage          statsTokens
	unconfirmed         map[string]int64
	deliveries          map[string]codexDelivery
	firstNano, lastNano int64
	firstLocate         string // "graph" | "explore"
	verbCalls           map[string]int
	verbResults         map[string]int
	verbBytes           map[string]int64
	kindCalls           map[string]int
	kindResults         map[string]int
	kindBytes           map[string]int64
	seenCalls           map[string]summaryCall
	usageByID           map[string]statsTokens
	unkeyed             statsTokens
	// displacement counts observed follow-up classes of locate calls with results.
	displacement map[string]int
	// covered is every counted locate result that names a file, for the gross estimate.
	covered []summaryCall
}

func newSessionAcc() *sessionAcc {
	return &sessionAcc{
		host:         hostClaude,
		verbCalls:    map[string]int{},
		verbResults:  map[string]int{},
		verbBytes:    map[string]int64{},
		kindCalls:    map[string]int{},
		kindResults:  map[string]int{},
		kindBytes:    map[string]int64{},
		seenCalls:    map[string]summaryCall{},
		usageByID:    map[string]statsTokens{},
		displacement: map[string]int{},
	}
}

// merge folds one transcript's summary into its owning session. Replayed calls count once,
// while later copies can supply missing results or more complete usage. Claude files merge in path
// order. Codex prefers longer timelines, using path order to break ties.
func (a *sessionAcc) merge(summary fileSummary) {
	if summary.CodexEvents > 0 {
		a.host = hostCodex
	} else if summary.Cursor {
		a.host = hostCursor
	}
	a.codexUsage = maxStatsTokens(a.codexUsage, summary.CodexUsage)
	if len(summary.Deliveries) > 0 && a.deliveries == nil {
		a.deliveries = map[string]codexDelivery{}
	}
	for id, d := range summary.Deliveries {
		if previous, seen := a.deliveries[id]; !seen || previous.Orphan {
			a.deliveries[id] = d
		}
	}
	if len(summary.Unconfirmed) > 0 && a.unconfirmed == nil {
		a.unconfirmed = map[string]int64{}
	}
	for id, n := range summary.Unconfirmed {
		a.unconfirmed[id] = max(a.unconfirmed[id], n)
	}
	if summary.FirstUnixNano != 0 && (a.firstNano == 0 || summary.FirstUnixNano < a.firstNano) {
		a.firstNano = summary.FirstUnixNano
	}
	if summary.LastUnixNano > a.lastNano {
		a.lastNano = summary.LastUnixNano
	}
	for _, call := range summary.Calls {
		if call.ID != "" {
			if previous, seen := a.seenCalls[call.ID]; seen {
				// Diverging rollouts may add unrelated events. Prefer a complete
				// result, then an unsplit delivery, then the longest partial copy.
				if a.host == hostCodex && !previous.HasResult && !call.HasResult {
					previous.Ambiguous = previous.Ambiguous || call.Ambiguous
					previous.Unattributed = max(previous.Unattributed, call.Unattributed)
					previous.Partial = max(previous.Partial, call.Partial)
					previous.Conflict = previous.Conflict || call.Conflict
					a.seenCalls[call.ID] = previous
				}
				// A replay can complete a call whose first copy had no result.
				// Keep its original classification and count the result only once.
				if !previous.HasResult && call.HasResult {
					previous.HasResult, previous.Bytes, previous.Disp = true, call.Bytes, call.Disp
					previous.Paths, previous.Root, previous.Top = call.Paths, call.Root, call.Top
					a.seenCalls[call.ID] = previous
					if previous.Verb != "" {
						a.verbResults[previous.Verb]++
						a.verbBytes[previous.Verb] += call.Bytes
						a.countDisplacement(previous)
						a.countCovered(previous)
					} else {
						a.kindResults[previous.Kind]++
						a.kindBytes[previous.Kind] += call.Bytes
					}
				}
				continue
			}
			a.seenCalls[call.ID] = call
		}
		if call.Verb != "" {
			a.verbCalls[call.Verb]++
			if call.HasResult {
				a.verbResults[call.Verb]++
				a.verbBytes[call.Verb] += call.Bytes
				a.countDisplacement(call)
				a.countCovered(call)
			}
			if a.firstLocate == "" {
				a.firstLocate = "graph"
			}
			continue
		}
		a.kindCalls[call.Kind]++
		if call.HasResult {
			a.kindResults[call.Kind]++
			a.kindBytes[call.Kind] += call.Bytes
		}
		if a.firstLocate == "" {
			a.firstLocate = "explore"
		}
	}
	for _, usage := range summary.Usage {
		// Usage grows as a message streams. Filename order does not identify
		// the final record, so a partial replay must not lower any counter.
		a.usageByID[usage.ID] = maxStatsTokens(a.usageByID[usage.ID], usage.Tokens)
	}
	a.unkeyed.Input += summary.Unkeyed.Input
	a.unkeyed.CacheWrite += summary.Unkeyed.CacheWrite
	a.unkeyed.CacheRead += summary.Unkeyed.CacheRead
	a.unkeyed.Output += summary.Unkeyed.Output
}

// countDisplacement records a locate result's class. A class-less locate result (which the scanner
// never produces) is left out of every class and therefore never credited.
func (a *sessionAcc) countDisplacement(call summaryCall) {
	if graphLocateVerbs[call.Verb] && call.HasResult && call.Disp != "" {
		a.displacement[call.Disp]++
	}
}

// countCovered keeps a locate result naming files for the gross estimate, which is priced at
// report time from the files on disk.
func (a *sessionAcc) countCovered(call summaryCall) {
	if graphLocateVerbs[call.Verb] && call.HasResult && len(call.Paths) > 0 {
		a.covered = append(a.covered, call)
	}
}

// tokens folds the per-message usage into the session's billed total. Integer addition is
// order-independent, so a map walk is deterministic here.
func (a *sessionAcc) tokens() statsTokens {
	total := a.unkeyed
	if a.host == hostCodex {
		total = a.codexUsage
	}
	for _, usage := range a.usageByID {
		total.Input += usage.Input
		total.CacheWrite += usage.CacheWrite
		total.CacheRead += usage.CacheRead
		total.Output += usage.Output
	}
	total.Total = total.Input + total.CacheWrite + total.CacheRead + total.Output
	return total
}

func addCounts(into, from map[string]int) {
	for key, value := range from {
		into[key] += value
	}
}

func addBytes(into, from map[string]int64) {
	for key, value := range from {
		into[key] += value
	}
}

func sumCounts(values map[string]int) int {
	total := 0
	for _, value := range values {
		total += value
	}
	return total
}

func sumBytes(values map[string]int64) int64 {
	var total int64
	for _, value := range values {
		total += value
	}
	return total
}

// locateTotals is the search+neighbors+impact subset: calls made, results observed, and the
// bytes those results returned. Only a result carries bytes, so only results can price a call.
func (a *sessionAcc) locateTotals() (calls, results int, bytes int64) {
	for verb := range graphLocateVerbs {
		calls += a.verbCalls[verb]
		results += a.verbResults[verb]
		bytes += a.verbBytes[verb]
	}
	return calls, results, bytes
}

// savingsBytes implements the model documented in savingsModelText, in integers so two runs over
// unchanged input cannot differ by a float ulp:
//
//	saved = locateResults * (exploreBytes / exploreResults) - locateBytes
//
// The subtracted term is exactly locateResults * (locateBytes / locateResults), which is why the
// graph-side division cancels and no per-call rounding accumulates.
//
// The result is SIGNED: larger graph results produce a modeled loss. Legacy JSON keeps
// its per-session floor, but human output uses the signed sum and a separate availability count.
//
// The 0 returned when either side is missing is a DIFFERENT zero: it means "one side of the
// comparison is absent", not "the comparison came out flat". It stays, and must not be conflated
// with a measured loss.
func (a *sessionAcc) savingsBytes() int64 {
	_, locateResults, locateBytes := a.locateTotals()
	exploreResults := sumCounts(a.kindResults)
	if locateResults == 0 || exploreResults == 0 {
		return 0
	}
	displaced := mulDiv(int64(locateResults)*substitutionRatio, sumBytes(a.kindBytes), int64(exploreResults))
	return displaced - locateBytes
}

// mulDiv computes a*b/c, truncating, without overflowing the a*b product — which on real
// transcript volumes already reaches ~10^13 and on adversarial input would silently wrap int64.
func mulDiv(a, b, c int64) int64 {
	if a <= 0 || b <= 0 || c <= 0 {
		return 0
	}
	hi, lo := bits.Mul64(uint64(a), uint64(b))
	if hi >= uint64(c) {
		return math.MaxInt64 // the quotient does not fit in 64 bits; saturate rather than wrap
	}
	quotient, _ := bits.Div64(hi, lo, uint64(c))
	if quotient > uint64(math.MaxInt64) {
		return math.MaxInt64
	}
	return int64(quotient)
}

// --- collector --------------------------------------------------------------------------

type transcriptFile struct {
	root     *os.Root // automatic Codex discovery only, path is relative to this root
	codex    bool
	path     string
	identity string // absolute resolved path, including a symlink target
	session  string
	size     int64
	modTime  time.Time
}

type statsCollector struct {
	// Both --transcript and the status line select one session.
	singleTranscript string

	oversized   int
	sessions    map[string]*sessionAcc
	cache       *statsCache
	considered  int
	transcripts int
	fromCache   int
	malformed   int
	// resume, when not nil, parses a transcript of statsCacheMinTranscriptBytes or more from its
	// checkpoint (the status line's); nil parses every file in full (`stats`).
	resume *transcriptResume
	// pruned are candidates skipped by the mtime prune before discovery. They are
	// not parsed, but their memo entries stay live.
	pruned []transcriptFile
}

func newStatsCollector() *statsCollector {
	return &statsCollector{sessions: map[string]*sessionAcc{}}
}

func (c *statsCollector) session(key string) *sessionAcc {
	acc, ok := c.sessions[key]
	if !ok {
		acc = newSessionAcc()
		c.sessions[key] = acc
	}
	return acc
}

func (c *statsCollector) tentativeSibling(file transcriptFile) bool {
	return c.singleTranscript != "" && file.path != c.singleTranscript
}

// run parses the candidate transcripts and folds them into sessions.
//
// First prune whole sessions by mtime. A project's transcripts can reach gigabytes,
// so avoid parsing inactive sessions just to discard their records.
//
// The prune is sound in ONE direction only. A file whose mtime precedes the window start cannot
// contain a record inside the window, because records are written by appending — dropping it is
// safe. The converse does not hold (a file touched today can carry months of older records), so
// the full-file summary below establishes whether a record-level pass is needed.
// Pruning is decided per SESSION, not per file, so a subagent transcript can never be separated
// from the transcript that owns it.
func (c *statsCollector) run(ctx context.Context, files []transcriptFile, cutoff time.Time) {
	c.cache.retain(append(slices.Clip(files), c.pruned...))
	// Pruned Cursor files belong to this checkout. Pruned Codex rollouts
	// come from a global store and have no confirmed checkout yet.
	c.considered = 0
	for _, file := range c.pruned {
		if strings.HasPrefix(file.session, "cursor\x00") {
			c.considered++
		}
	}
	bySession := make(map[string][]transcriptFile)
	for _, file := range files {
		if !c.tentativeSibling(file) {
			c.considered++
		}
		bySession[file.session] = append(bySession[file.session], file)
	}
	for key, group := range bySession {
		// A path-based directory group can still contain standalone Cursor
		// files whose host record was beyond the prefix probe. Only a member
		// of the shared session can extend its window.
		checkOwner := c.singleTranscript == "" && !cutoff.IsZero() && len(group) > 1 && !group[0].codex
		for i, file := range group {
			if ctx.Err() != nil {
				return
			}
			if !cutoff.IsZero() && file.modTime.Before(cutoff) {
				continue
			}
			var active *windowedTranscript
			if checkOwner || c.tentativeSibling(file) {
				item, ok := c.loadTranscript(ctx, file)
				if !ok {
					continue
				}
				if item.summary.Cursor {
					// Count this independent session once, then keep looking
					// for a recent member of the shared session.
					c.mergeTranscripts(ctx, key, group[i:i+1], cutoff, &item)
					continue
				}
				active = &item
			}
			c.mergeTranscripts(ctx, key, group, cutoff, active)
			break
		}
	}
	if ctx.Err() == nil {
		c.cache.save()
	}
}

// A call or billed message belongs to the window in which it first appeared.
// Track excluded IDs across the session, since a fork can replay the same
// history in a different transcript. Never persist this window in the memo.
type statsWindow struct {
	codexBefore statsTokens
	cutoff      time.Time
	calls       map[string]bool
	usage       map[string]bool
}

func (w *statsWindow) exclude(summary fileSummary) {
	w.codexBefore = maxStatsTokens(w.codexBefore, summary.CodexUsage)
	for id := range summary.Unconfirmed {
		w.calls[id] = true
	}
	for _, call := range summary.Calls {
		if call.ID != "" {
			w.calls[call.ID] = true
		}
	}
	for _, usage := range summary.Usage {
		w.usage[usage.ID] = true
	}
}

func (w *statsWindow) hasReplay(summary fileSummary) bool {
	for _, d := range summary.Deliveries {
		if d.Orphan && w.calls[d.CallID] {
			return true
		}
	}
	for id := range summary.Unconfirmed {
		if w.calls[id] {
			return true
		}
	}
	for _, call := range summary.Calls {
		if w.calls[call.ID] {
			return true
		}
	}
	for _, usage := range summary.Usage {
		if w.usage[usage.ID] {
			return true
		}
	}
	return false
}

type windowedTranscript struct {
	file    transcriptFile
	summary fileSummary
	cached  bool
}

// Rescanning replaces only the report's view. The memo still holds the
// full summary, but a file we had to parse is no longer a cache hit.
func (c *statsCollector) rescan(ctx context.Context, t *windowedTranscript, w *statsWindow) bool {
	if t.cached {
		c.fromCache--
		t.cached = false
	}
	var ok bool
	if t.file.codex {
		t.summary, ok = c.summariseCodex(ctx, t.file, w)
	} else {
		t.summary, ok = summariseTranscriptSince(t.file.readPath(), w)
	}
	return ok
}

func (c *statsCollector) mergeTranscripts(ctx context.Context, key string, files []transcriptFile, cutoff time.Time, active *windowedTranscript) {
	var pending []windowedTranscript
	newWindow := func() *statsWindow {
		return &statsWindow{cutoff: cutoff, calls: map[string]bool{}, usage: map[string]bool{}}
	}
	window := newWindow()
	for len(files) > 0 {
		file := files[0]
		files = files[1:]
		if ctx.Err() != nil {
			return
		}
		var item windowedTranscript
		if active != nil && !file.modTime.Before(cutoff) {
			// Earlier fresh siblings were counted separately or excluded.
			// Older files still supply replay history in the original order.
			if file.path != active.file.path {
				continue
			}
			item = *active
			active = nil
		} else {
			var ok bool
			item, ok = c.loadTranscript(ctx, file)
			if !ok {
				continue
			}
		}
		summary := item.summary
		if summary.Cursor {
			if c.singleTranscript != "" {
				files = nil // The selected file is first and owns no subagents.
			}
			// A recent Claude file cannot revive an expired Cursor session.
			if !cutoff.IsZero() && file.modTime.Before(cutoff) {
				continue
			}
		}
		c.countTranscript(item)
		c.transcripts++
		c.malformed += summary.Malformed
		if !cutoff.IsZero() && summary.FirstUnixNano != 0 && summary.FirstUnixNano < cutoff.UnixNano() {
			// A Cursor file in the same directory as a Claude session
			// has independent replay IDs, even with identical call IDs.
			fileWindow := window
			if summary.Cursor {
				fileWindow = newWindow()
			}
			if summary.LastUnixNano < cutoff.UnixNano() {
				fileWindow.exclude(summary)
				continue
			}
			if !c.rescan(ctx, &item, fileWindow) {
				continue
			}
		}
		if summary.Cursor {
			c.session("cursor\x00" + file.readPath()).merge(item.summary)
			continue
		}
		if cutoff.IsZero() && !file.codex {
			c.session(key).merge(summary)
			continue
		}
		pending = append(pending, item)
	}
	// For a replayed Codex session prefer the timeline with the most
	// observations. A shorter prefix can miss the delivery or a later read.
	// Stable ties preserve the existing path order for Claude subagents.
	if len(pending) > 1 && pending[0].file.codex {
		sort.SliceStable(pending, func(i, j int) bool { return pending[i].summary.CodexEvents > pending[j].summary.CodexEvents })
	}
	// The original may sort after its replay. Rebuild affected timelines
	// before merging so excluded calls cannot count as follow-ups either.
	for _, item := range pending {
		if window.hasReplay(item.summary) && !c.rescan(ctx, &item, window) {
			continue
		}
		c.session(key).merge(item.summary)
	}
	// A Codex excerpt can repeat the final snapshot without its baseline.
	// Subtract the greatest known pre-window counters once for the session.
	if acc := c.sessions[key]; acc != nil && acc.host == hostCodex {
		u, before := &acc.codexUsage, window.codexBefore
		u.Input = max(0, u.Input-before.Input)
		u.CacheRead = max(0, u.CacheRead-before.CacheRead)
		u.CacheWrite = max(0, u.CacheWrite-before.CacheWrite)
		u.Output = max(0, u.Output-before.Output)
	}
}

// Read the target whose identity was captured during enumeration, even if an
// alias has since been retargeted.
func (file transcriptFile) readPath() string {
	if file.identity != "" {
		return file.identity
	}
	return file.path
}

func (c *statsCollector) countTranscript(item windowedTranscript) {
	if c.tentativeSibling(item.file) {
		c.considered++
	}
	if item.cached {
		c.fromCache++
	}
}

func (c *statsCollector) loadTranscript(ctx context.Context, file transcriptFile) (windowedTranscript, bool) {
	sibling := c.tentativeSibling(file)
	if sibling && file.identifyStandaloneSession() {
		return windowedTranscript{}, false
	}
	summary, cached := c.cache.lookup(file)
	if !cached {
		var ok bool
		summary, ok = c.readSummary(ctx, file)
		if !ok {
			return windowedTranscript{}, false
		}
		c.cache.store(file, summary)
	}
	// A long preamble can hide the host from the prefix probe. Admit
	// siblings only after checking the complete (possibly cached) summary.
	if sibling && summary.Cursor {
		return windowedTranscript{}, false
	}
	return windowedTranscript{file: file, summary: summary, cached: cached}, true
}

func (c *statsCollector) readSummary(ctx context.Context, file transcriptFile) (fileSummary, bool) {
	path := file.readPath()
	var summary fileSummary
	var ok bool
	if file.codex {
		summary, ok = c.summariseCodex(ctx, file, nil)
	} else if c.resume != nil && file.size >= statsCacheMinTranscriptBytes {
		summary, ok = c.resume.summarise(path)
	} else {
		summary, ok = summariseTranscript(path)
	}
	if !ok || ctx.Err() != nil {
		return fileSummary{}, false
	}
	return summary, true
}

// listTranscriptFiles enumerates the `*.jsonl` in scope with the size and mtime the memo keys
// on. Top-level `<session>.jsonl` files are sessions; subagent transcripts live under
// `<session>/subagents/*.jsonl` and are folded into the owning session so delegated exploration
// is not invisible.
//
// When single is set, root names ONE transcript file rather than a directory: that file plus the
// `<session>/` sibling directory holding its subagent transcripts. Both key to the same session,
// so the accounting is byte-for-byte what the directory walk would produce for that session. It
// exists because a project's transcript directory can reach gigabytes, which a per-render caller
// (status line) cannot afford to walk.
func listTranscriptFiles(root string, single bool) ([]transcriptFile, error) {
	if !single {
		return walkTranscripts(root, root, true)
	}
	base := filepath.Dir(root)
	files := []transcriptFile{}
	if file, ok := transcriptFileAt(root, sessionKeyForPath(base, root)); ok {
		files = append(files, file)
	}
	subagents := strings.TrimSuffix(root, ".jsonl")
	if subagents == root {
		return files, nil
	}
	if info, err := os.Stat(subagents); err != nil || !info.IsDir() {
		return files, nil //nolint:nilerr // a session without subagent transcripts is the common case
	}
	nested, err := walkTranscripts(subagents, base, false)
	if err != nil {
		return nil, err
	}
	// Keep the selected file first, even when WalkDir cleaned a path
	// component. The subagent paths are already sorted by walkTranscripts.
	return append(files, nested...), nil
}

func walkTranscripts(dir, keyRoot string, reportRootError bool) ([]transcriptFile, error) {
	var files []transcriptFile
	err := filepath.WalkDir(dir, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			if reportRootError && path == dir {
				return err
			}
			return nil //nolint:nilerr // an unreadable subtree must not fail the whole report
		}
		if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".jsonl") {
			return nil
		}
		if file, ok := transcriptFileAt(path, sessionKeyForPath(keyRoot, path)); ok {
			files = append(files, file)
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	sort.Slice(files, func(i, j int) bool { return files[i].path < files[j].path })
	return files, nil
}

// transcriptFileAt follows transcript symlinks while keeping the alias's session grouping.
// Cache identity and window pruning use the resolved target, not the symlink's metadata.
func transcriptFileAt(path, session string) (transcriptFile, bool) {
	identity, err := filepath.EvalSymlinks(path)
	if err != nil {
		return transcriptFile{}, false
	}
	identity, err = filepath.Abs(identity)
	if err != nil {
		return transcriptFile{}, false
	}
	info, err := os.Stat(identity)
	if err != nil || !info.Mode().IsRegular() {
		return transcriptFile{}, false
	}
	return transcriptFile{path: path, identity: identity, session: session, size: info.Size(), modTime: info.ModTime()}, true
}

// sessionKeyForPath folds `<session>/subagents/agent-x.jsonl` back onto `<session>`.
func sessionKeyForPath(root, path string) string {
	rel, err := filepath.Rel(root, path)
	if err != nil {
		return strings.TrimSuffix(filepath.Base(path), ".jsonl")
	}
	parts := strings.Split(filepath.ToSlash(rel), "/")
	if len(parts) > 1 {
		return parts[0]
	}
	return strings.TrimSuffix(parts[0], ".jsonl")
}

func decodeContentBlocks(raw json.RawMessage) []contentBlock {
	if len(raw) == 0 {
		return nil
	}
	var blocks []contentBlock
	if err := json.Unmarshal(raw, &blocks); err != nil {
		return nil
	}
	return blocks
}

// graphLookupOutcomeResult reports a tool_result the harness marked as failed only
// because graph exited ExitNoMatch or ExitAmbiguous: the lookup still printed its
// answer (candidates, or every matching definition), so it is not an error.
// Claude Code's Bash results start "Exit code N" for a non-zero status.
func graphLookupOutcomeResult(text string) bool {
	first, _, _ := strings.Cut(text, "\n")
	first = strings.TrimSpace(first)
	return first == fmt.Sprintf("Exit code %d", ExitNoMatch) || first == fmt.Sprintf("Exit code %d", ExitAmbiguous)
}

// toolResultText normalises the two shapes a tool_result carries: a plain string, or an array
// of content blocks.
func toolResultText(raw json.RawMessage) string {
	if len(raw) == 0 {
		return ""
	}
	var asString string
	if err := json.Unmarshal(raw, &asString); err == nil {
		return asString
	}
	var blocks []contentBlock
	if err := json.Unmarshal(raw, &blocks); err == nil {
		var builder strings.Builder
		for _, block := range blocks {
			builder.WriteString(block.Text)
		}
		return builder.String()
	}
	return string(raw)
}

// graphVerbFromToolUse detects a graph invocation inside a Bash command. Both the plugin form
// (`entire graph query`) and the direct binary form (`/path/to/entire-graph query`) count,
// but only in COMMAND position of a pipeline segment and only when followed by a known verb —
// otherwise a repo path that merely ends in "entire-graph" would be mistaken for a call.
func graphVerbFromToolUse(block contentBlock) (string, bool) {
	if block.Name != "Bash" {
		return "", false
	}
	command, _ := block.Input["command"].(string)
	if command == "" {
		return "", false
	}
	return graphVerbFromCommand(command)
}

func graphVerbFromCommand(command string) (string, bool) {
	return graphVerbFromCommandDepth(command, 0)
}

// graphVerbFromCommandDepth classifies the top-level segments first and then every command
// substitution body, recursively. The substitution is masked as ONE opaque word at the top level
// (see shellQuoteMask), so a call inside `x=$(cd /repo && entire graph impact ...)` is reached only
// here. isExploringShellCommandDepth recurses identically: both arms must see the same commands.
func graphVerbFromCommandDepth(command string, depth int) (string, bool) {
	if verb, ok := graphVerbFromSegments(command); ok {
		return verb, true
	}
	if depth >= maxSubstitutionDepth {
		return "", false
	}
	for _, body := range shellSubstitutionBodies(command) {
		if verb, ok := graphVerbFromCommandDepth(body, depth+1); ok {
			return verb, true
		}
	}
	return "", false
}

func graphVerbFromSegments(command string) (string, bool) {
	for _, segment := range splitShellSegments(command) {
		fields := strings.Fields(segment)
		for index := 0; index < len(fields); index++ {
			word := shellWord(fields[index])
			if word == "" || strings.Contains(word, "=") {
				continue
			}
			base := filepath.Base(word)
			if commandPrefixes[base] || base == "timeout" {
				index = skipGraphWrapperArgs(base, fields, index)
				continue
			}
			rest := fields[index+1:]
			if base == "entire" && len(rest) > 0 && shellWord(rest[0]) == "graph" {
				if verb, ok := firstGraphVerb(rest[1:]); ok {
					return verb, true
				}
			}
			if base == "entire" && len(rest) > 0 && shellWord(rest[0]) == "sem" {
				if verb, ok := firstSemVerb(rest[1:]); ok {
					return verb, true
				}
			}
			if base == "entire-graph" {
				if verb, ok := firstGraphVerb(rest); ok {
					return verb, true
				}
			}
			break // this segment's command word is something else
		}
	}
	return "", false
}

// graphRepoFromCommand returns the --repo argument of the graph call in command, or "" when that
// call passes none. It finds the call exactly where graphVerbFromCommandDepth does: top-level
// segments first, then command substitution bodies.
func graphRepoFromCommand(command string) string {
	return graphRepoFromCommandDepth(command, 0)
}

func graphRepoFromCommandDepth(command string, depth int) string {
	for _, segment := range splitShellSegments(command) {
		if _, ok := graphVerbFromSegments(segment); !ok {
			continue
		}
		return graphRepoFromWords(shellArgWords(segment))
	}
	if depth >= maxSubstitutionDepth {
		return ""
	}
	for _, body := range shellSubstitutionBodies(command) {
		if repo := graphRepoFromCommandDepth(body, depth+1); repo != "" {
			return repo
		}
	}
	return ""
}

// graphRepoFromWords reads --repo only among the arguments after `entire graph <verb>`,
// `entire sem <verb>` or `entire-graph <verb>`, so a wrapper's own options never count.
func graphRepoFromWords(words []string) string {
	for index, word := range words {
		verbAt := -1
		switch base := filepath.Base(word); {
		case base == "entire" && index+2 < len(words) && (words[index+1] == "graph" || words[index+1] == "sem"):
			verbAt = index + 2
		case base == "entire-graph" && index+1 < len(words):
			verbAt = index + 1
		}
		if verbAt < 0 {
			continue
		}
		args := words[verbAt+1:]
		for at, arg := range args {
			if arg == "--repo" && at+1 < len(args) {
				return args[at+1]
			}
			if value, ok := strings.CutPrefix(arg, "--repo="); ok {
				return value
			}
		}
		return ""
	}
	return ""
}

// shellArgWords splits one shell segment into words the way the shell does: whitespace inside
// quotes or a substitution does not split (shellQuoteMask), and quoting is removed from each
// word, so `--query 'how does --repo work'` is two words and `--repo="C:/My Repo"` is one.
func shellArgWords(segment string) []string {
	runes := []rune(segment)
	literal := shellQuoteMask(runes)
	var words []string
	var current []rune
	for index, character := range runes {
		if !literal[index] && (character == ' ' || character == '\t') {
			if len(current) > 0 {
				words = append(words, shellUnquote(current))
				current = current[:0]
			}
			continue
		}
		current = append(current, character)
	}
	if len(current) > 0 {
		words = append(words, shellUnquote(current))
	}
	return words
}

// shellUnquote removes quoting from one word. Single quotes are literal. A backslash escapes the
// next character outside quotes, and inside double quotes only before $, a backtick, ", \ or a
// newline, as in POSIX sh (so "C:\Users" keeps its backslash).
func shellUnquote(word []rune) string {
	var out []rune
	var quote rune
	for index := 0; index < len(word); index++ {
		character := word[index]
		switch {
		case quote == 0 && (character == '\'' || character == '"'):
			quote = character
		case quote != 0 && character == quote:
			quote = 0
		case character == '\\' && quote != '\'' && index+1 < len(word) &&
			(quote == 0 || strings.ContainsRune("$`\"\\\n", word[index+1])):
			index++
			out = append(out, word[index])
		default:
			out = append(out, character)
		}
	}
	return string(out)
}

// graphRoot is the directory a graph call resolved its named paths against.
type graphRoot struct {
	Dir string `json:"dir"`
	// Top: the call passed no --repo, so the graph resolved the checkout containing Dir.
	Top bool `json:"top"`
	// Unknown: the command line does not say which directory the call ran in.
	Unknown bool `json:"unknown"`
}

// graphCallRootFromCommand is graphCallRoot for the graph call in command, run from the directory
// the top-level segments before it moved to with cd. It finds the call where graphRepoFromCommand
// does. An absolute --repo is the root whatever any cd before the call did. Otherwise a cd moves
// only as `cd DIR` (also `builtin cd DIR`, `command cd DIR`, or inside a `{ ...; }` group)
// followed by `&&`, `;` or a newline, to a DIR the command spells out (cdTarget); any other cd
// form, a `pushd`, or a segment starting with `(` before the call leaves the root unknown. A cd in
// a pipeline element (`cd DIR | ...`, or a `{ ...; }` group piped to or from another command)
// moves nothing outside that element, because bash runs each element in a subshell. A call found
// only inside a command substitution of a command that runs a cd anywhere has an unknown root. A
// command without cd resolves as graphCallRoot always has.
func graphCallRootFromCommand(command, cwd string) graphRoot {
	segments := splitShellSeparated(command)
	elements := shellPipelineElements(segments)
	for at, segment := range segments {
		if _, ok := graphVerbFromSegments(segment.text); !ok {
			continue
		}
		repo := graphRepoFromWords(shellArgWords(segment.text))
		if filepath.IsAbs(repo) {
			return graphCallRoot(repo, cwd)
		}
		dir := cwd
		for index, before := range segments[:at] {
			if elements[index] != 0 && elements[index] != elements[at] {
				continue // another pipeline element's subshell: it moves nothing here
			}
			moved, ok := shellSegmentDir(before, dir)
			if !ok {
				return graphRoot{Unknown: true}
			}
			dir = moved
		}
		return graphCallRoot(repo, dir)
	}
	repo := graphRepoFromCommand(command)
	if filepath.IsAbs(repo) {
		return graphCallRoot(repo, cwd)
	}
	if commandRunsCd(command, 0) {
		return graphRoot{Unknown: true}
	}
	return graphCallRoot(repo, cwd)
}

// shellPipelineElements numbers, for each segment, the pipeline element it runs in when that
// element is one of two or more joined by `|`; 0 is a segment in no such pipeline. A `{ ...; }`
// group piped to or from another command is one element. Bash runs each such element in a
// subshell, so a cd in one moves only the segments after it in the same element.
func shellPipelineElements(segments []shellSegment) []int {
	elements := make([]int, len(segments))
	next := 0
	var groups []int // the index of each open `{` segment
	for index, segment := range segments {
		if (index > 0 && shellPipe(segments[index-1].separator)) || shellPipe(segment.separator) {
			next++
			elements[index] = next
		}
		words := shellArgWords(segment.text)
		if len(words) > 0 && words[0] == "{" {
			groups = append(groups, index)
		}
		if len(words) > 0 && words[0] == "}" && len(groups) > 0 {
			open := groups[len(groups)-1]
			groups = groups[:len(groups)-1]
			if (open > 0 && shellPipe(segments[open-1].separator)) || shellPipe(segment.separator) {
				next++
				for inner := open; inner <= index; inner++ {
					elements[inner] = next
				}
			}
		}
	}
	return elements
}

// shellPipe reports whether separator joins two pipeline elements: `|` or `|&`, possibly followed
// by newlines.
func shellPipe(separator string) bool {
	rest := strings.ReplaceAll(separator, "\n", "")
	return rest == "|" || rest == "|&"
}

// shellSegment is one splitShellSegments segment and the separator run that follows it, "" for
// the last.
type shellSegment struct {
	text, separator string
}

// splitShellSeparated is splitShellSegments keeping the separators: the same segments, each with
// the run of `|`, `;`, `&` and newline characters after it.
func splitShellSeparated(command string) []shellSegment {
	runes := []rune(stripHeredocBodies(command))
	literal := shellQuoteMask(runes)
	var segments []shellSegment
	var current []rune
	for index, character := range runes {
		if !literal[index] && strings.ContainsRune("|;&\n", character) {
			if len(current) > 0 {
				segments = append(segments, shellSegment{text: string(current)})
				current = current[:0]
			}
			if len(segments) > 0 {
				segments[len(segments)-1].separator += string(character)
			}
			continue
		}
		current = append(current, character)
	}
	if len(current) > 0 {
		segments = append(segments, shellSegment{text: string(current)})
	}
	return segments
}

// shellSegmentDir is the working directory after segment runs in dir, or false when it cannot be
// told: the segment starts a subshell with `(`, runs pushd, or is a cd other than `cd DIR`
// followed by `&&`, `;` or a newline to a DIR cdTarget resolves. Any other segment leaves dir.
func shellSegmentDir(segment shellSegment, dir string) (string, bool) {
	if strings.HasPrefix(strings.TrimLeft(segment.text, " \t"), "(") {
		return "", false
	}
	name, operands, ok := shellDirectoryCommand(shellArgWords(segment.text))
	if !ok {
		return dir, true
	}
	if name == "pushd" || len(operands) != 1 || !cdCarries(segment.separator) {
		return "", false
	}
	return cdTarget(operands[0], dir)
}

// shellDirectoryCommand is the directory-changing command a segment's words run, with its
// operands: cd, also as `builtin cd` or `command cd`, or pushd. A leading `{` word (a brace group,
// which runs in the current shell, so its cd carries) is skipped. ok is false for any other
// command.
func shellDirectoryCommand(words []string) (name string, operands []string, ok bool) {
	if len(words) > 0 && words[0] == "{" {
		words = words[1:]
	}
	if len(words) > 0 && (words[0] == "builtin" || words[0] == "command") {
		words = words[1:]
	}
	if len(words) == 0 || (words[0] != "cd" && words[0] != "pushd") {
		return "", nil, false
	}
	return words[0], words[1:], true
}

// cdCarries reports whether a cd followed by separator moves the next segment: `&&`, `;` or
// newlines, possibly with newlines around them. After `|`, `||` or `&` the next segment may run
// without the cd, or in another shell.
func cdCarries(separator string) bool {
	rest := strings.ReplaceAll(separator, "\n", "")
	return separator != "" && (rest == "" || rest == "&&" || rest == ";")
}

// cdTarget is the directory `cd target` moves to from dir, or false when the command line does not
// spell it out: a $ or backtick expands, ~ is the home, - the previous directory, and a flag or an
// empty operand is not a plain DIR. On Windows the Git Bash form /x/rest is X:\rest, and any other
// path rooted without a drive letter, or a drive-relative C:rest, has no directory to resolve.
func cdTarget(target, dir string) (string, bool) {
	if target == "" || strings.ContainsAny(target, "$`") || strings.HasPrefix(target, "~") || strings.HasPrefix(target, "-") {
		return "", false
	}
	if runtime.GOOS == "windows" {
		if len(target) >= 2 && target[0] == '/' && isASCIILetter(target[1]) && (len(target) == 2 || target[2] == '/') {
			return filepath.Clean(strings.ToUpper(target[1:2]) + `:\` + filepath.FromSlash(target[min(3, len(target)):])), true
		}
		if strings.HasPrefix(target, "/") || strings.HasPrefix(target, `\`) ||
			(filepath.VolumeName(target) != "" && !filepath.IsAbs(target)) {
			return "", false
		}
	}
	if filepath.IsAbs(target) {
		return filepath.Clean(target), true
	}
	return filepath.Join(dir, target), true
}

func isASCIILetter(character byte) bool {
	return (character >= 'a' && character <= 'z') || (character >= 'A' && character <= 'Z')
}

// commandRunsCd reports whether any segment of command, or of a command substitution in it, runs
// cd (also as `builtin cd` or `command cd`), including inside a `(` or `{` group.
func commandRunsCd(command string, depth int) bool {
	for _, segment := range splitShellSegments(command) {
		if name, _, ok := shellDirectoryCommand(shellArgWords(strings.TrimLeft(segment, " \t({"))); ok && name == "cd" {
			return true
		}
	}
	if depth >= maxSubstitutionDepth {
		return false
	}
	for _, body := range shellSubstitutionBodies(command) {
		if commandRunsCd(body, depth+1) {
			return true
		}
	}
	return false
}

// graphCallRoot mirrors resolveRepo. An explicit --repo is used as given (the graph prints paths
// relative to it, even for a subdirectory), made absolute against the record's cwd; a relative
// --repo with no cwd stays relative and is resolved against the report's --repo. With no --repo
// the graph resolves the git toplevel of its cwd, so the root is that cwd (else the report's
// --repo, dir "") with top set.
func graphCallRoot(repo, cwd string) graphRoot {
	switch {
	case repo == "":
		return graphRoot{Dir: cwd, Top: true}
	case filepath.IsAbs(repo) || cwd == "":
		return graphRoot{Dir: repo}
	default:
		return graphRoot{Dir: filepath.Join(cwd, repo)}
	}
}

// graphWrapperValueFlags are wrapper options whose value is the NEXT word (`nice -n 15`,
// `timeout -s KILL 60`, `env -u NAME`, `sudo -u user`, `xargs -I {}`).
var graphWrapperValueFlags = map[string]map[string]bool{
	"nice":    {"-n": true, "--adjustment": true},
	"timeout": {"-s": true, "--signal": true, "-k": true, "--kill-after": true},
	"env":     {"-u": true, "--unset": true, "-C": true, "--chdir": true},
	"sudo":    {"-u": true, "-g": true, "-C": true, "-D": true, "-h": true, "-p": true, "-U": true},
	"xargs":   {"-I": true, "-n": true, "-P": true, "-L": true, "-s": true, "-d": true, "-E": true, "-a": true},
}

// skipGraphWrapperArgs returns the index of the wrapper's last own word, so the caller resumes at
// the wrapped command: its options (and an option's value), and timeout's DURATION operand.
// Without this `nice -n 15 entire graph query` read "-n" as the command word and the call was
// counted nowhere. `command -v`/`-V` only looks a name up, so it ends the segment.
func skipGraphWrapperArgs(wrapper string, fields []string, index int) int {
	valueFlags := graphWrapperValueFlags[wrapper]
	for index+1 < len(fields) {
		next := shellWord(fields[index+1])
		if next == "--" {
			index++
			break
		}
		if len(next) < 2 || !strings.HasPrefix(next, "-") {
			break
		}
		if wrapper == "command" && (next == "-v" || next == "-V") {
			return len(fields)
		}
		index++
		if valueFlags[next] {
			index++
		}
	}
	if wrapper == "timeout" && index+1 < len(fields) {
		index++ // DURATION
	}
	return index
}

// firstSemVerb matches the `entire sem <verb>` form. The CLI's own agent instructions recommend
// `entire sem edges` and `entire sem symbols` by name as the deterministic callers/definitions
// lookup, and they were counted in NEITHER arm: not a graph call, and not exploration either — so
// a session driven entirely by them read as a session that used no tool at all. They are counted
// as graph calls; the savings model still prices only graphLocateVerbs, so nothing here is
// credited with a displacement it did not make.
func firstSemVerb(fields []string) (string, bool) {
	if len(fields) == 0 {
		return "", false
	}
	verb := strings.TrimLeft(shellWord(fields[0]), "-")
	if semGraphVerbs[verb] {
		return verb, true
	}
	return "", false
}

func firstGraphVerb(fields []string) (string, bool) {
	if len(fields) == 0 {
		return "", false
	}
	verb := strings.TrimLeft(shellWord(fields[0]), "-")
	switch verb {
	case "v":
		verb = "version"
	case "h":
		verb = "help"
	}
	if graphVerbs[verb] {
		return verb, true
	}
	return "", false
}

func shellWord(field string) string {
	return strings.Trim(field, "\"'`()")
}

// explorationKindFromToolUse classifies the tool calls the graph is meant to displace.
func explorationKindFromToolUse(block contentBlock) (string, bool) {
	switch block.Name {
	case "Read":
		if _, ok := block.Input["offset"]; ok {
			return kindReadRange, true
		}
		if _, ok := block.Input["limit"]; ok {
			return kindReadRange, true
		}
		return kindReadWhole, true
	case "Grep":
		return kindGrep, true
	case "Glob":
		return kindGlob, true
	case "Bash":
		command, _ := block.Input["command"].(string)
		if isExploringShellCommand(command) {
			return kindBash, true
		}
	}
	return "", false
}

// isExploringShellCommand reports whether a Bash call's purpose was to LOCATE code in the
// repository. Two rules decide it, and both were absent before:
//
//   - Only the LEADING stage of each pipeline is classified. Everything downstream of a `|`
//     reshapes text that is already in context; it reads nothing. Matching any pipe segment whose
//     first word was grep/rg/head/tail/sed/awk turned `go test ./... 2>&1 | tail -40` into a locate
//     call.
//   - A WRITE is not a locate, however grep-shaped it looks. No redirection was parsed at all, so
//     `cat > file`, `cat <<'EOF' > file`, `tee` and `sed -i` all counted as exploration — and a
//     here-document's BODY was read as if its lines were commands.
//
// Measured over a real 2,690-transcript corpus, against the classifier this replaces: the
// pipeline-head rule alone removes 32,303 of 100,273 exploration calls (32.2%), write detection
// removes a further 4,502 on top of it, 36,805 in total (36.7%). The calls removed averaged 1,016
// returned bytes against 3,117 for the ones kept, so the measured exploration price per call — the
// thing the savings model divides by — rose 32.8%.
//
// Command substitutions are classified too, by the same rules applied to each body: the outer
// statement's pipeline and write check are decided with the substitution masked, and then every
// `$(...)`/backtick body is a command of its own. `files=$(cd internal && grep -rln Foo .)` is a
// search; `cat $(git log --oneline | head -5) > summary.txt` is a write whose inner pipeline is
// headed by `git log`, which locates nothing.
func isExploringShellCommand(command string) bool {
	return isExploringShellCommandDepth(command, 0)
}

func isExploringShellCommandDepth(command string, depth int) bool {
	if command == "" {
		return false
	}
	for _, stage := range pipelineHeadStages(command) {
		if isWritingShellStage(stage) {
			continue
		}
		if bashExploreCommands[shellCommandWord(stage)] {
			return true
		}
	}
	if depth >= maxSubstitutionDepth {
		return false
	}
	for _, body := range shellSubstitutionBodies(command) {
		if isExploringShellCommandDepth(body, depth+1) {
			return true
		}
	}
	return false
}

// maxSubstitutionDepth bounds how deeply nested command substitutions are classified, so a
// pathological command cannot make the recursion grow with its length.
const maxSubstitutionDepth = 8

// shellSubstitutionBodies returns the body of every OUTERMOST command substitution in a command,
// in order: the text inside `$(...)` and inside a backtick pair. Bodies nested inside a body are
// left for the caller's recursion. `$((...))` is arithmetic, not a command, and is skipped whole.
//
// Single-quoted text expands nothing and is skipped; double-quoted text DOES expand substitutions
// (`x="$(entire graph search ...)"` runs the search), so it is scanned. Here-document bodies are
// removed first, as everywhere else in this file. A substitution that never closes ends the scan:
// its text was already split by the unmasked top-level reading shellQuoteMask falls back to.
func shellSubstitutionBodies(command string) []string {
	runes := []rune(stripHeredocBodies(command))
	var bodies []string
	inDouble := false
	for index := 0; index < len(runes); index++ {
		character := runes[index]
		switch {
		case character == '\\':
			index++
		case character == '\'' && !inDouble:
			end := indexRuneFrom(runes, index+1, '\'')
			if end < 0 {
				return bodies
			}
			index = end
		case character == '"':
			inDouble = !inDouble
		case character == '$' && index+1 < len(runes) && runes[index+1] == '(':
			arithmetic := index+2 < len(runes) && runes[index+2] == '('
			end := substitutionEnd(runes, index+2, substitutionParen)
			if end < 0 {
				return bodies
			}
			if !arithmetic {
				bodies = append(bodies, string(runes[index+2:end]))
			}
			index = end
		case character == '`':
			end := substitutionEnd(runes, index+1, substitutionBacktick)
			if end < 0 {
				return bodies
			}
			bodies = append(bodies, string(runes[index+1:end]))
			index = end
		}
	}
	return bodies
}

const (
	substitutionParen = iota
	substitutionDouble
	substitutionBacktick
)

// substitutionEnd returns the index of the rune that closes the construct opened just before start
// — a `)` for `$(`, a backtick for a backtick — or -1 when it never closes. It tracks quotes,
// escapes and nested constructs with an explicit stack, so nesting depth costs no Go stack.
func substitutionEnd(runes []rune, start int, open int) int {
	stack := []int{open}
	for index := start; index < len(runes); index++ {
		character := runes[index]
		if character == '\\' {
			index++
			continue
		}
		opensSubstitution := character == '$' && index+1 < len(runes) && runes[index+1] == '('
		switch stack[len(stack)-1] {
		case substitutionBacktick:
			// An unescaped backtick always closes; nothing nests inside without escaping.
			if character == '`' {
				stack = stack[:len(stack)-1]
			}
		case substitutionDouble:
			switch {
			case character == '"':
				stack = stack[:len(stack)-1]
			case opensSubstitution:
				stack = append(stack, substitutionParen)
				index++
			case character == '`':
				stack = append(stack, substitutionBacktick)
			}
		default: // substitutionParen
			switch {
			case character == '\'':
				end := indexRuneFrom(runes, index+1, '\'')
				if end < 0 {
					return -1
				}
				index = end
			case character == '"':
				stack = append(stack, substitutionDouble)
			case character == '`':
				stack = append(stack, substitutionBacktick)
			case opensSubstitution:
				stack = append(stack, substitutionParen)
				index++
			case character == '(':
				stack = append(stack, substitutionParen)
			case character == ')':
				stack = stack[:len(stack)-1]
			}
		}
		if len(stack) == 0 {
			return index
		}
	}
	return -1
}

func indexRuneFrom(runes []rune, start int, target rune) int {
	for index := start; index < len(runes); index++ {
		if runes[index] == target {
			return index
		}
	}
	return -1
}

// shellCommandWord returns the command a stage runs — wrappers (`rtk`, `sudo`, `xargs`) and
// leading VAR=value assignments skipped — or "" when the stage runs nothing.
func shellCommandWord(stage string) string {
	for _, field := range strings.Fields(stage) {
		word := shellWord(field)
		if word == "" || strings.Contains(word, "=") {
			continue
		}
		word = filepath.Base(word)
		if commandPrefixes[word] {
			continue
		}
		return word
	}
	return ""
}

// pipelineHeadStages splits a command into its STATEMENTS (`;`, `&&`, `||`, a background `&`, a
// newline) and returns the leading stage of each — the text up to that statement's first `|`.
//
// Per statement, not per command: `cd internal && grep -rn foo .` is a real search, so every
// statement's head is classified, not just the first one in the string.
//
// This deliberately does NOT reuse splitShellSegments. That splitter is shared with
// graphVerbFromCommand, which legitimately needs non-first segments (`cd /repo && entire graph
// neighbors --symbol Foo`), so narrowing it in place would stop the graph half of the report from
// finding its own calls. Two readers, two rules, two splitters.
// Quoting is honoured throughout: `git commit -m "fix: a; grep the logs"` is ONE commit, not two
// statements the second of which searches.
func pipelineHeadStages(command string) []string {
	runes := []rune(stripHeredocBodies(command))
	literal := shellQuoteMask(runes)
	var stages []string
	var current []rune
	capturing := true
	endStatement := func() {
		if capturing {
			stages = append(stages, string(current))
		}
		current = current[:0]
		capturing = true
	}
	for index := 0; index < len(runes); index++ {
		character := runes[index]
		switch {
		case literal[index]:
			// Inside quotes nothing is an operator; it is just text the command carries.
			if capturing {
				current = append(current, character)
			}
		case character == '\n' || character == ';':
			endStatement()
		case character == '&':
			switch {
			case index+1 < len(runes) && runes[index+1] == '&' && !literal[index+1]:
				index++
				endStatement()
			case index+1 < len(runes) && runes[index+1] == '>' && !literal[index+1]:
				// `&>` / `&>>` send both streams to a file. It is a redirect, and splitting the
				// statement there hid the redirect from the write check that runs on the head.
				if capturing {
					current = append(current, character)
				}
			case previousNonSpaceIsRedirect(runes, literal, index):
				// `2>&1` duplicates a file descriptor; it is not a statement boundary.
				if capturing {
					current = append(current, character)
				}
			default:
				endStatement() // backgrounding operator
			}
		case character == '|':
			if index+1 < len(runes) && runes[index+1] == '|' && !literal[index+1] {
				index++
				endStatement()
				continue
			}
			// The head of this pipeline is complete; the rest of the statement only reshapes it.
			if capturing {
				stages = append(stages, string(current))
				current = current[:0]
			}
			capturing = false
		default:
			if capturing {
				current = append(current, character)
			}
		}
	}
	endStatement()
	return stages
}

// shellQuoteMask marks the runes of a command that are inside single or double quotes, or are a
// backslash escape and the character it escapes. Every scanner below consults it, because none of
// the operators they look for — `|`, `;`, `&`, `>`, `<<` — is an operator inside quotes:
// `git commit -m "fix: a; grep the logs"` is one commit, and `cat "odd>name.txt"` is a read.
//
// Command substitution is masked the same way: in `cat $(git log | head -5) > out.txt` the `|`
// belongs to the substituted command, and splitting the outer statement there hid its `> out.txt`
// redirect from the write check. `$(...)` nests (and so does `$((...))` arithmetic); a backtick
// substitution does not. Quotes inside a substitution are still tracked, so `$(grep ")" x)` closes
// at the last parenthesis, not the quoted one.
//
// A command whose quotes or substitutions do not balance gets an all-false mask: masking to
// end-of-string on an unterminated quote would hide every later statement, and falling back to the
// unquoted reading is this file's pre-existing behaviour, so the failure stays bounded.
func shellQuoteMask(runes []rune) []bool {
	masked := make([]bool, len(runes))
	var quote rune
	depth := 0
	backtick := false
	for index := 0; index < len(runes); index++ {
		character := runes[index]
		inSubstitution := depth > 0 || backtick
		switch {
		case character == '\\' && quote != '\'':
			masked[index] = true
			if index+1 < len(runes) {
				masked[index+1] = true
				index++
			}
		case quote != 0:
			masked[index] = true
			if character == quote {
				quote = 0
			}
		case character == '\'' || character == '"':
			quote = character
			masked[index] = true
		case character == '$' && index+1 < len(runes) && runes[index+1] == '(':
			masked[index], masked[index+1] = true, true
			depth++
			index++
		case character == '(' && depth > 0:
			masked[index] = true
			depth++
		case character == ')' && depth > 0:
			masked[index] = true
			depth--
		case character == '`':
			masked[index] = true
			backtick = !backtick
		case inSubstitution:
			masked[index] = true
		}
	}
	if quote != 0 || depth != 0 || backtick {
		return make([]bool, len(runes))
	}
	return masked
}

func previousNonSpaceIsRedirect(runes []rune, literal []bool, index int) bool {
	for cursor := index - 1; cursor >= 0; cursor-- {
		if literal[cursor] {
			return false
		}
		switch runes[cursor] {
		case ' ', '\t':
			continue
		case '>':
			return true
		default:
			return false
		}
	}
	return false
}

// stripHeredocBodies removes here-document BODIES before anything is classified. A body is data
// being written into a file, not a sequence of commands: `cat > run.sh <<'EOF'` followed by a line
// reading `grep -rn foo .` is ONE write, and treating the payload's lines as statements counted the
// file's contents as locate calls. The opening line survives — it is a real command — and so does
// everything after the terminator.
func stripHeredocBodies(command string) string {
	if !strings.Contains(command, "<<") {
		return command
	}
	lines := strings.Split(command, "\n")
	kept := make([]string, 0, len(lines))
	for index := 0; index < len(lines); index++ {
		kept = append(kept, lines[index])
		openers := heredocOpeners(lines[index])
		cursor, closed := index+1, len(openers) > 0
		for openerIndex, opener := range openers {
			terminator := -1
			for ; cursor < len(lines); cursor++ {
				line := strings.TrimSuffix(lines[cursor], "\r")
				if opener.stripTabs {
					line = strings.TrimLeft(line, "\t")
				}
				if line == opener.word {
					terminator = cursor
					cursor++
					break
				}
			}
			if terminator < 0 {
				// A completed earlier body establishes this as a heredoc command.
				// Shells consume the unfinished subsequent body through EOF; those
				// bytes cannot become commands merely because its closer is absent.
				if openerIndex > 0 {
					return strings.Join(kept, "\n")
				}
				closed = false
				break
			}
		}
		if closed {
			index = cursor - 1
		}
	}
	return strings.Join(kept, "\n")
}

// heredocDelimiter returns the terminator word a line's here-document opens with, or "" when it
// opens none.
//
// It is deliberately conservative, because a false positive costs real commands: stripHeredocBodies
// would discard the lines that follow. Three guards here, and stripHeredocBodies adds a fourth by
// refusing to strip an unterminated first body. Once an earlier body closes,
// unfinished subsequent bodies are unambiguous data through EOF:
//
//   - the `<<` must be OUTSIDE quotes, so `echo "count << 2"` opens nothing;
//   - `<<<` is a here-STRING, whose data is on the same line;
//   - the word must be quoted (`<<'EOF'`) or an unquoted SHOUTING identifier (EOF, PY, PYEOF) —
//     the shapes real here-documents actually use. That is what rejects `std::cout << x` and
//     `n << 2`, whose operands are a lowercase word and a number.
//
// A lowercase unquoted delimiter (`<<eof`) is therefore missed, and the command falls back to
// being classified line by line — the behaviour that predates this function, so the failure is
// bounded rather than destructive.
type heredocOpener struct {
	word      string
	stripTabs bool
}

func heredocDelimiter(line string) string {
	openers := heredocOpeners(line)
	if len(openers) > 0 {
		return openers[0].word
	}
	return ""
}
func heredocOpeners(line string) []heredocOpener {
	var openers []heredocOpener
	runes := []rune(line)
	literal := shellQuoteMask(runes)
	for index := 0; index < len(runes); index++ {
		if literal[index] || runes[index] != '<' {
			continue
		}
		if index+1 >= len(runes) || runes[index+1] != '<' || literal[index+1] {
			continue
		}
		position := index + 2
		if position < len(runes) && runes[position] == '<' && !literal[position] {
			index = position // here-string
			continue
		}
		stripTabs := position < len(runes) && runes[position] == '-'
		if stripTabs {
			position++
		}
		for position < len(runes) && (runes[position] == ' ' || runes[position] == '\t') {
			position++
		}
		word, quoted := heredocWord(runes[position:])
		if word != "" && (quoted || isShoutingWord(word)) {
			openers = append(openers, heredocOpener{word, stripTabs})
		}
		index = position - 1
	}
	return openers
}

// heredocWord reads the delimiter token after a `<<`, reporting whether it was quoted. A quoted
// delimiter is unambiguous, so it is accepted whatever it spells.
func heredocWord(runes []rune) (string, bool) {
	if len(runes) == 0 {
		return "", false
	}
	if runes[0] == '\'' || runes[0] == '"' {
		for cursor := 1; cursor < len(runes); cursor++ {
			if runes[cursor] == runes[0] {
				return string(runes[1:cursor]), true
			}
		}
		return "", false
	}
	end := 0
	for end < len(runes) && !strings.ContainsRune(" \t|;&<>()'\"", runes[end]) {
		end++
	}
	return string(runes[:end]), false
}

// isShoutingWord reports whether a word is an all-caps identifier — EOF, PY, PYEOF, SQL2. It is
// the shape an unquoted here-document delimiter takes in practice, and the cheapest way to tell
// one from the right-hand side of a shift or a stream insertion.
func isShoutingWord(word string) bool {
	hasLetter := false
	for _, character := range word {
		switch {
		case character >= 'A' && character <= 'Z':
			hasLetter = true
		case character >= '0' && character <= '9' || character == '_':
		default:
			return false
		}
	}
	return hasLetter
}

// isWritingShellStage reports whether a stage's purpose is to write rather than to read. The
// command word alone cannot tell: `cat x.go` is a read and `cat > x.go` is a file being created,
// and the difference is entirely in the redirection nobody was parsing.
func isWritingShellStage(stage string) bool {
	switch word := shellCommandWord(stage); word {
	case "tee", "cat", "sed":
		return writingShellStage(word, stage, hasStdoutRedirect(stage), heredocDelimiter(stage) != "")
	}
	return false
}

// writingShellStage holds the write rules once for every transcript format.
// The caller supplies the redirect and here-document facts of the stage.
func writingShellStage(word, stage string, stdoutRedirected, heredoc bool) bool {
	switch word {
	case "tee":
		// tee always names a file to write, with or without a redirect.
		return true
	case "cat":
		return stdoutRedirected || heredoc
	case "sed":
		return hasInPlaceFlag(stage) || stdoutRedirected
	}
	return false
}

// hasStdoutRedirect reports whether a stage sends STDOUT to a file. `2>` is excluded on purpose:
// silencing stderr is something a read does too, and treating `cat x.go 2>/dev/null` as a write
// would drop a real read. A `>` inside quotes is not a redirect either — `cat "odd>name.txt"` reads
// a file whose name contains the character.
func hasStdoutRedirect(stage string) bool {
	runes := []rune(stage)
	literal := shellQuoteMask(runes)
	for index, character := range runes {
		if character != '>' || literal[index] {
			continue
		}
		if index+1 < len(runes) && runes[index+1] == '&' {
			continue
		}
		if index > 0 && (runes[index-1] == '<' || runes[index-1] == '>') {
			continue
		}
		// IO_NUMBER is an entire unquoted numeric token, not a filename suffix.
		start := index
		for start > 0 && !literal[start-1] && runes[start-1] >= '0' && runes[start-1] <= '9' {
			start--
		}
		if start < index && (start == 0 || strings.ContainsRune(" \t\r\n;|&()<>", runes[start-1])) {
			descriptor := strings.TrimLeft(string(runes[start:index]), "0")
			if descriptor != "1" {
				continue
			}
		}
		return true
	}
	return false
}

// hasInPlaceFlag reports whether a `sed` stage edits its input in place. GNU takes an optional
// suffix (`-i.bak`), BSD a separate one (`-i ”`), and short flags bundle (`-ni`).
func hasInPlaceFlag(stage string) bool {
	for _, field := range strings.Fields(stage) {
		word := shellWord(field)
		if word == "--in-place" || strings.HasPrefix(word, "--in-place=") {
			return true
		}
		if len(word) < 2 || word[0] != '-' || word[1] == '-' {
			continue
		}
		flags := word[1:]
		if cut := strings.IndexAny(flags, ".='\""); cut >= 0 {
			flags = flags[:cut]
		}
		if strings.ContainsRune(flags, 'i') {
			return true
		}
	}
	return false
}

// splitShellSegments is the GRAPH side's splitter: every `|`/`;`/`&`/newline segment, because an
// `entire graph` invocation is a real call wherever in the command it sits. The exploration side
// uses pipelineHeadStages instead — see the note there before narrowing this.
//
// The two sides differ in WHICH segments they classify, not in what counts as a segment boundary.
// Both honour quoting and both ignore here-document bodies, because an instrument that discounts a
// quoted `grep` while still counting a quoted `entire graph query` is biased, not merely imprecise:
// `git commit -m "risky; entire graph query foo"` is a commit, and the body of `cat > run.sh
// <<'EOF'` is a file being written whichever tool its lines name.
func splitShellSegments(command string) []string {
	runes := []rune(stripHeredocBodies(command))
	literal := shellQuoteMask(runes)
	var segments []string
	var current []rune
	for index, character := range runes {
		if !literal[index] && (character == '|' || character == ';' || character == '&' || character == '\n') {
			if len(current) > 0 {
				segments = append(segments, string(current))
				current = current[:0]
			}
			continue
		}
		current = append(current, character)
	}
	if len(current) > 0 {
		segments = append(segments, string(current))
	}
	return segments
}

// --- aggregation and rendering ----------------------------------------------------------

func (c *statsCollector) finish(report *statsResponse, cutoff time.Time) {
	if report.ByHost == nil {
		report.ByHost = map[string]*statsHostCounts{}
	}
	report.OversizedCodexTranscripts = c.oversized
	report.Transcripts = c.transcripts
	report.TranscriptsConsidered = c.considered
	report.TranscriptsFromCache = c.fromCache
	report.MalformedLinesSkipped = c.malformed

	var cutoffNano int64
	if !cutoff.IsZero() {
		cutoffNano = cutoff.UnixNano()
	}

	verbCalls := map[string]int{}
	verbBytes := map[string]int64{}
	kindCalls := map[string]int{}
	kindBytes := map[string]int64{}

	keys := make([]string, 0, len(c.sessions))
	for key := range c.sessions {
		keys = append(keys, key)
	}
	sort.Strings(keys)

	var windowStart, windowEnd int64
	var exploreResults int
	sizer := newCoveredFileSizer(report.RepoRoot)
	defer sizer.close()
	for _, key := range keys {
		acc := c.sessions[key]
		if cutoffNano != 0 && acc.lastNano != 0 && acc.lastNano < cutoffNano {
			continue
		}
		tokens := acc.tokens()
		graphCalls := sumCounts(acc.verbCalls)
		exploreCalls := sumCounts(acc.kindCalls)
		orphanResults, orphanBytes := acc.orphanTotals()
		if graphCalls == 0 && exploreCalls == 0 && tokens.Total == 0 && len(acc.unconfirmed) == 0 && orphanResults == 0 {
			continue
		}
		report.Sessions++
		if acc.firstNano != 0 && (windowStart == 0 || acc.firstNano < windowStart) {
			windowStart = acc.firstNano
		}
		if acc.lastNano > windowEnd {
			windowEnd = acc.lastNano
		}
		if acc.host == hostCodex {
			report.OrphanResults += orphanResults
			report.UnattributedReturnedBytes += orphanBytes
			report.UnconfirmedBatches += len(acc.unconfirmed)
			report.UnattributedReturnedBytes += sumBytes(acc.unconfirmed)
			for _, call := range acc.seenCalls {
				if call.HasResult {
					continue
				}
				if call.Ambiguous {
					report.AmbiguousCalls++
					report.UnattributedReturnedBytes += call.Unattributed
				} else {
					report.IncompleteCalls++
					if call.Conflict {
						report.ConflictingSnapshots++
					}
					report.PartialReturnedBytes += call.Partial
				}
			}
		}
		report.GraphCalls += graphCalls
		report.ExplorationCalls += exploreCalls
		host := report.ByHost[acc.host]
		if host == nil {
			host = &statsHostCounts{}
			report.ByHost[acc.host] = host
		}
		host.Sessions++
		host.GraphCalls += graphCalls
		host.ExplorationCalls += exploreCalls
		host.GraphReturnedBytes += sumBytes(acc.verbBytes)
		host.ExplorationReturnedBytes += sumBytes(acc.kindBytes)
		host.SessionTokens.add(tokens)
		switch acc.firstLocate {
		case "graph":
			report.SessionsWithLocate++
			report.GraphFirstSessions++
		case "explore":
			report.SessionsWithLocate++
		}
		addCounts(verbCalls, acc.verbCalls)
		addBytes(verbBytes, acc.verbBytes)
		addCounts(kindCalls, acc.kindCalls)
		addBytes(kindBytes, acc.kindBytes)
		report.SessionTokens.add(tokens)

		locateCalls, locateResults, locateBytes := acc.locateTotals()
		report.GraphLocateCalls += locateCalls
		report.CreditedGraphCalls += locateResults
		report.GraphLocateReturnedBytes += locateBytes
		sessionExploreResults := sumCounts(acc.kindResults)
		exploreResults += sessionExploreResults
		if locateResults > 0 && sessionExploreResults > 0 {
			report.SessionsWithSavingsComparison++
		}
		// Preserve the legacy positive-only sum; human output uses the signed model.
		saved := acc.savingsBytes()
		report.EstimatedSavingsBytesUnfloored += saved
		report.GraphLocateDisplaced += acc.displacement[followUpNone]
		report.GraphLocateRequery += acc.displacement[followUpRequery]
		report.GraphLocateReadOverlapping += acc.displacement[followUpReadOverlapping]
		report.GraphLocateReadDifferentRegion += acc.displacement[followUpReadDifferent]
		report.GraphLocateReadUnknownSpan += acc.displacement[followUpReadUnknownSpan]
		report.GraphLocateReadShared += acc.displacement[followUpReadShared]
		report.GraphLocateCensored += acc.displacement[followUpCensored]
		report.GraphLocateError += acc.displacement[followUpError]
		report.GraphLocateIneligible += acc.displacement[followUpIneligible]
		if locateResults > 0 && sessionExploreResults > 0 {
			report.ObservedNetBytes += acc.modeledBalanceBytes()
			report.ModeledBalanceCreditedResults += acc.displacement[followUpNone]
			report.ComparableGraphLocateResults += locateResults
		}
		if saved > 0 {
			report.EstimatedSavingsBytes += saved
			report.SessionsWithPositiveSavings++
		}
		for _, call := range acc.covered {
			report.GrossCoveredBytes += max(0, sizer.size(call)-call.Bytes)
		}
	}

	report.GraphByVerb = sortedCounts(verbCalls, verbBytes, nil)
	report.ExplorationByKind = sortedCounts(kindCalls, kindBytes, explorationKindOrder)
	for _, entry := range report.GraphByVerb {
		report.GraphReturnedBytes += entry.ReturnedBytes
	}
	for _, entry := range report.ExplorationByKind {
		report.ExplorationReturnedBytes += entry.ReturnedBytes
	}
	report.GraphReturnedTokens = report.GraphReturnedBytes / bytesPerToken
	report.ExplorationReturnedTokens = report.ExplorationReturnedBytes / bytesPerToken
	report.EstimatedSavingsTokens = report.EstimatedSavingsBytes / bytesPerToken
	report.EstimatedSavingsTokensUnfloored = report.EstimatedSavingsBytesUnfloored / bytesPerToken
	report.ObservedNetTokens = report.ObservedNetBytes / bytesPerToken
	report.GrossCoveredEstTokens = report.GrossCoveredBytes / bytesPerToken
	report.GraphLocateReadAnyway = report.GraphLocateReadOverlapping + report.GraphLocateReadDifferentRegion +
		report.GraphLocateReadUnknownSpan + report.GraphLocateReadShared
	if classified := followUpClassified(*report); classified > 0 {
		rate := func(count int) float64 { return roundTo(float64(count)/float64(classified), 4) }
		report.NoFollowUpRate = rate(report.GraphLocateDisplaced)
		report.RequeryRate = rate(report.GraphLocateRequery)
		report.FollowUpReadRate = rate(report.GraphLocateReadAnyway)
		report.CensoredRate = rate(report.GraphLocateCensored)
		report.ErrorRate = rate(report.GraphLocateError)
		report.IneligibleRate = rate(report.GraphLocateIneligible)
	}
	if report.CreditedGraphCalls > 0 {
		report.GraphBytesPerLocateCall = roundTo(
			float64(report.GraphLocateReturnedBytes)/float64(report.CreditedGraphCalls), 2)
	}
	if exploreResults > 0 {
		report.ExplorationBytesPerCall = roundTo(
			float64(report.ExplorationReturnedBytes)/float64(exploreResults), 2)
	}
	if report.SessionTokens.Total > 0 {
		report.EstimatedSavingsPct = roundTo(float64(report.EstimatedSavingsTokens)*100/float64(report.SessionTokens.Total), 2)
	}
	if report.SessionsWithLocate > 0 {
		report.GraphFirstRate = roundTo(float64(report.GraphFirstSessions)/float64(report.SessionsWithLocate), 4)
	}
	if windowStart != 0 {
		report.WindowStart = time.Unix(0, windowStart).UTC().Format(time.RFC3339)
	}
	if windowEnd != 0 {
		report.WindowEnd = time.Unix(0, windowEnd).UTC().Format(time.RFC3339)
	}
}

// coveredFileSizer prices the gross estimate from the files on disk at report time. Each root is
// resolved and opened once, and each distinct (root, path) is statted once. Reads go through
// os.Root, so an absolute, `..`-escaping, symlink-escaping or UNC path NAMED BY A RESULT is
// refused rather than followed. A refused, missing or non-regular path is size 0. Checkout roots
// are found by a filesystem walk (discoverImplicitCheckoutRoot); stats never runs git.
type coveredFileSizer struct {
	reportRepo string
	tops       map[string]string   // a call's cwd -> the checkout root containing it
	roots      map[string]*os.Root // nil when the root cannot be opened
	sizes      map[string]map[string]int64
}

func newCoveredFileSizer(reportRepo string) *coveredFileSizer {
	return &coveredFileSizer{
		reportRepo: reportRepo,
		tops:       map[string]string{},
		roots:      map[string]*os.Root{},
		sizes:      map[string]map[string]int64{},
	}
}

// remoteVolume reports a root spelled on a UNC or device volume: anything but a drive letter on
// Windows, never elsewhere. The check is lexical on the spelling only. It does not see a
// junction, symlink or mapped drive that redirects a local-looking path to the network.
func remoteVolume(root string) bool {
	return len(filepath.VolumeName(root)) > 2
}

// resolve is the absolute root a call's named paths are relative to, or "" when it has none.
func (z *coveredFileSizer) resolve(call summaryCall) string {
	root := call.Root
	switch {
	case root == "":
		root = z.reportRepo
	case !filepath.IsAbs(root) && z.reportRepo != "":
		root = filepath.Join(z.reportRepo, root)
	}
	if root == "" || !call.Top || remoteVolume(root) {
		return root
	}
	top, ok := z.tops[root]
	if !ok {
		top = root
		if found, discovered := discoverImplicitCheckoutRoot(root); discovered {
			top = found
		}
		z.tops[root] = top
	}
	return top
}

// size sums the on-disk bytes of the distinct paths a call names under its resolved root.
func (z *coveredFileSizer) size(call summaryCall) int64 {
	root := z.resolve(call)
	if root == "" {
		return 0
	}
	opened, ok := z.roots[root]
	if !ok {
		var err error
		// A UNC or device root is never opened: opening `\\host\share` is itself network I/O,
		// before os.Root can refuse anything.
		if remoteVolume(root) {
			opened = nil
		} else if opened, err = os.OpenRoot(root); err != nil {
			opened = nil
		}
		z.roots[root] = opened
		z.sizes[root] = map[string]int64{}
	}
	if opened == nil {
		return 0
	}
	known := z.sizes[root]
	seen := map[string]bool{}
	var total int64
	for _, path := range call.Paths {
		if seen[path] {
			continue
		}
		seen[path] = true
		size, ok := known[path]
		if !ok {
			if info, err := opened.Stat(filepath.FromSlash(path)); err == nil && info.Mode().IsRegular() {
				size = info.Size()
			}
			known[path] = size
		}
		total += size
	}
	return total
}

func (z *coveredFileSizer) close() {
	for _, root := range z.roots {
		if root != nil {
			_ = root.Close()
		}
	}
}

func sortedCounts(calls map[string]int, bytes map[string]int64, order []string) []statsCount {
	out := make([]statsCount, 0, len(calls))
	seen := map[string]bool{}
	appendEntry := func(name string) {
		if seen[name] {
			return
		}
		seen[name] = true
		out = append(out, statsCount{
			Name:           name,
			Calls:          calls[name],
			ReturnedBytes:  bytes[name],
			ReturnedTokens: bytes[name] / bytesPerToken,
		})
	}
	for _, name := range order {
		if calls[name] > 0 {
			appendEntry(name)
		}
	}
	remaining := make([]string, 0, len(calls))
	for name := range calls {
		if !seen[name] {
			remaining = append(remaining, name)
		}
	}
	sort.Slice(remaining, func(i, j int) bool {
		if calls[remaining[i]] != calls[remaining[j]] {
			return calls[remaining[i]] > calls[remaining[j]]
		}
		return remaining[i] < remaining[j]
	})
	for _, name := range remaining {
		appendEntry(name)
	}
	return out
}

// roundTo rounds half away from zero. The previous int64-truncating implementation rounded
// negatives the wrong way and was undefined for values outside int64 range; math.Round has
// neither problem and is identical on the non-negative values this report produces.
func roundTo(value float64, places int) float64 {
	if math.IsNaN(value) || math.IsInf(value, 0) {
		return 0
	}
	factor := math.Pow(10, float64(places))
	return math.Round(value*factor) / factor
}

const statsPrefix = "[entire-graph]"

// writeStatsSummary is one line with the sign, assumption and availability at the point of use.
func writeStatsSummary(out io.Writer, report statsResponse) {
	if !report.SessionsDirFound {
		fmt.Fprintf(out, "%s no coding-agent session transcripts for this repo yet (looked in %s)\n",
			statsPrefix, termsafe.Line(report.SessionsDir))
		return
	}
	if report.Sessions == 0 {
		fmt.Fprintf(out, "%s no sessions in this window (--since %s); widen it with --since all%s\n",
			statsPrefix, termsafe.Line(report.Since), oversizedSummary(report))
		return
	}
	fmt.Fprintf(out, "%s %s%s\n", statsPrefix, followUpSummary(report), deliverySummary(report)+oversizedSummary(report))
}

func oversizedSummary(r statsResponse) string {
	if r.OversizedCodexTranscripts == 0 {
		return ""
	}
	return fmt.Sprintf(" · skipped %d Codex rollout(s) over %d MiB", r.OversizedCodexTranscripts, codexRolloutLimit>>20)
}

func deliverySummary(r statsResponse) string {
	var out strings.Builder
	if r.IncompleteCalls != 0 {
		fmt.Fprintf(&out, " · %d incomplete calls", r.IncompleteCalls)
		if r.PartialReturnedBytes > 0 {
			fmt.Fprintf(&out, " (%d partial bytes)", r.PartialReturnedBytes)
		}
	}
	if r.ConflictingSnapshots == 1 {
		out.WriteString(" · 1 conflicting snapshot")
	} else if r.ConflictingSnapshots != 0 {
		fmt.Fprintf(&out, " · %d conflicting snapshots", r.ConflictingSnapshots)
	}
	if r.OrphanResults == 1 {
		out.WriteString(" · 1 orphan result")
	} else if r.OrphanResults != 0 {
		fmt.Fprintf(&out, " · %d orphan results", r.OrphanResults)
	}
	if r.UnconfirmedBatches != 0 {
		fmt.Fprintf(&out, " · %d unconfirmed batches", r.UnconfirmedBatches)
	}
	if r.AmbiguousCalls != 0 {
		fmt.Fprintf(&out, " · %d ambiguous calls", r.AmbiguousCalls)
	}
	if r.UnattributedReturnedBytes != 0 {
		fmt.Fprintf(&out, " (%d unattributed bytes)", r.UnattributedReturnedBytes)
	}
	return out.String()
}

// followUpClassified is the reconcilable denominator: every observed locate result, in one class.
func followUpClassified(report statsResponse) int {
	return report.GraphLocateDisplaced + report.GraphLocateRequery + report.GraphLocateReadAnyway +
		report.GraphLocateCensored + report.GraphLocateError + report.GraphLocateIneligible
}

// followUpSummary is the headline. It leads with what was OBSERVED (follow-up rates over every
// observed locate result), and states the modeled balance only with its assumption and its own
// population at the point of use, so it never reads as measured savings.
func followUpSummary(report statsResponse) string {
	classified := followUpClassified(report)
	if classified == 0 {
		return "observed follow-up: no graph locate results"
	}
	observed := fmt.Sprintf("observed follow-up of %s graph locate results (next %d calls after delivery): "+
		"re-query %s, read named file %s, none %s, censored %s, error/ineligible %s",
		humanInt(int64(classified)), report.DisplacementWindowCalls,
		percent(report.RequeryRate), percent(report.FollowUpReadRate), percent(report.NoFollowUpRate),
		percent(report.CensoredRate), percent(report.ErrorRate+report.IneligibleRate))
	if report.SessionsWithSavingsComparison == 0 {
		return observed + "; modeled balance unavailable (no session has both result types)"
	}
	signed := humanInt(report.ObservedNetTokens)
	if report.ObservedNetTokens > 0 {
		signed = "+" + signed
	}
	return fmt.Sprintf("%s; modeled balance %s est. tokens if each of %s no-follow-up results (of %s in %s sessions "+
		"with both result types) replaced one average exploration result (assumed; not measured savings)",
		observed, signed, humanInt(int64(report.ModeledBalanceCreditedResults)),
		humanInt(int64(report.ComparableGraphLocateResults)), humanInt(int64(report.SessionsWithSavingsComparison)))
}

func statsModelSummary(report statsResponse) string {
	if report.SessionsWithSavingsComparison == 0 {
		return "1:1 context model: unavailable (no session has both result types)"
	}
	signed := humanInt(report.EstimatedSavingsTokensUnfloored)
	if report.EstimatedSavingsTokensUnfloored > 0 {
		signed = "+" + signed
	}
	return "1:1 context model: " + signed + " est. tokens; not measured savings; assumes 100% displaced"
}

func writeStatsText(out io.Writer, report statsResponse) {
	fmt.Fprintln(out, "entire graph stats")
	fmt.Fprintf(out, "  repo:     %s\n", valueOrUnset(report.RepoRoot))
	if report.CursorSessionsDirMissing {
		fmt.Fprintln(out, "  Cursor: no matching transcript directory for this checkout")
	}
	for _, store := range report.DevinStoresUnreadable {
		fmt.Fprintf(out, "  Devin: cannot read %s\n", store)
	}
	if !report.SessionsDirFound {
		fmt.Fprintf(out, "  sessions: not found (looked in %s)\n", report.SessionsDir)
		fmt.Fprintln(out)
		fmt.Fprintln(out, "No coding-agent session transcripts exist for this repo yet, so there is")
		fmt.Fprintln(out, "nothing to compare. Run some work with `entire graph query` and re-run this.")
		return
	}
	fmt.Fprintf(out, "  sessions: %s\n", report.SessionsDir)
	if report.CodexSessionsDir != "" && report.CodexSessionsDir != report.SessionsDir {
		fmt.Fprintf(out, "  Codex sessions in %s\n", report.CodexSessionsDir)
	}
	if report.CursorSessionsDir != "" && report.CursorSessionsDir != report.SessionsDir {
		fmt.Fprintf(out, "  Cursor sessions in %s\n", report.CursorSessionsDir)
	}
	if report.DevinSessionsDir != "" && report.DevinSessionsDir != report.SessionsDir {
		fmt.Fprintf(out, "  Devin sessions in %s\n", report.DevinSessionsDir)
	}
	fmt.Fprintf(out, "  window:   --since %s · %d session(s), %d of %d transcript file(s) parsed%s\n",
		report.Since, report.Sessions, report.Transcripts, report.TranscriptsConsidered, oversizedSummary(report))
	if report.WindowStart != "" {
		fmt.Fprintf(out, "  covering: %s → %s\n", report.WindowStart, report.WindowEnd)
	}
	fmt.Fprintln(out)

	if report.Sessions == 0 {
		fmt.Fprintln(out, "No sessions in this window. Widen it with --since all.")
		return
	}

	fmt.Fprintf(out, "graph calls: %s · exploration calls: %s%s\n",
		humanInt(int64(report.GraphCalls)),
		humanInt(int64(report.ExplorationCalls)), deliverySummary(report))
	for _, name := range []string{hostClaude, hostCodex, hostCursor, hostDevin} {
		if host := report.ByHost[name]; host != nil {
			fmt.Fprintf(out, "  %s: sessions %d · graph calls %d · exploration calls %d\n",
				name, host.Sessions, host.GraphCalls, host.ExplorationCalls)
		}
	}
	fmt.Fprintln(out)

	if len(report.GraphByVerb) > 0 {
		fmt.Fprintln(out, "graph calls by verb")
		fmt.Fprintf(out, "  %-22s %8s %14s\n", "verb", "calls", "est. tokens")
		for _, entry := range report.GraphByVerb {
			fmt.Fprintf(out, "  %-22s %8s %14s\n", entry.Name, humanInt(int64(entry.Calls)), humanInt(entry.ReturnedTokens))
		}
		fmt.Fprintf(out, "  %-22s %8s %14s\n", "TOTAL", humanInt(int64(report.GraphCalls)), humanInt(report.GraphReturnedTokens))
		fmt.Fprintln(out)
	}

	if len(report.ExplorationByKind) > 0 {
		fmt.Fprintln(out, "observed exploration calls")
		fmt.Fprintf(out, "  %-22s %8s %14s\n", "kind", "calls", "est. tokens")
		for _, entry := range report.ExplorationByKind {
			fmt.Fprintf(out, "  %-22s %8s %14s\n", entry.Name, humanInt(int64(entry.Calls)), humanInt(entry.ReturnedTokens))
		}
		fmt.Fprintf(out, "  %-22s %8s %14s\n", "TOTAL", humanInt(int64(report.ExplorationCalls)), humanInt(report.ExplorationReturnedTokens))
		fmt.Fprintln(out)
	}

	fmt.Fprintln(out, "session usage tokens (reported by transcripts)")
	fmt.Fprintf(out, "  input %s · cache write %s · cache read %s · output %s · total %s\n",
		humanInt(report.SessionTokens.Input), humanInt(report.SessionTokens.CacheWrite),
		humanInt(report.SessionTokens.CacheRead), humanInt(report.SessionTokens.Output),
		humanInt(report.SessionTokens.Total))
	fmt.Fprintln(out)

	fmt.Fprintln(out, "observed bytes per result (not monetary cost)")
	fmt.Fprintf(out, "  graph locate %s bytes/call · exploration %s bytes/call\n",
		strconv.FormatFloat(report.GraphBytesPerLocateCall, 'f', -1, 64),
		strconv.FormatFloat(report.ExplorationBytesPerCall, 'f', -1, 64))
	fmt.Fprintln(out)

	fmt.Fprintln(out, followUpSummary(report))
	fmt.Fprintf(out, "  no follow-up %s · re-query %s · read named file %s (overlapping %s, different region %s, unknown span %s, shared %s) · censored %s · error %s · ineligible %s\n",
		humanInt(int64(report.GraphLocateDisplaced)), humanInt(int64(report.GraphLocateRequery)),
		humanInt(int64(report.GraphLocateReadAnyway)), humanInt(int64(report.GraphLocateReadOverlapping)),
		humanInt(int64(report.GraphLocateReadDifferentRegion)), humanInt(int64(report.GraphLocateReadUnknownSpan)),
		humanInt(int64(report.GraphLocateReadShared)),
		humanInt(int64(report.GraphLocateCensored)), humanInt(int64(report.GraphLocateError)),
		humanInt(int64(report.GraphLocateIneligible)))
	for _, line := range wrapText(followUpModelText, 88) {
		fmt.Fprintf(out, "  %s\n", line)
	}
	fmt.Fprintln(out)

	fmt.Fprintln(out, statsModelSummary(report))
	fmt.Fprintf(out, "  observed graph locate results: %d of %d graph calls (query/search/neighbors/impact only)\n",
		report.CreditedGraphCalls, report.GraphCalls)
	fmt.Fprintf(out, "  sessions with both result types: %d of %d\n",
		report.SessionsWithSavingsComparison, report.Sessions)
	for _, line := range wrapText(savingsModelText, 88) {
		fmt.Fprintf(out, "  %s\n", line)
	}
}

func percent(rate float64) string {
	return fmt.Sprintf("%.0f%%", rate*100)
}

func humanInt(value int64) string {
	text := strconv.FormatInt(value, 10)
	negative := strings.HasPrefix(text, "-")
	text = strings.TrimPrefix(text, "-")
	var parts []string
	for len(text) > 3 {
		parts = append([]string{text[len(text)-3:]}, parts...)
		text = text[:len(text)-3]
	}
	parts = append([]string{text}, parts...)
	joined := strings.Join(parts, ",")
	if negative {
		return "-" + joined
	}
	return joined
}

func wrapText(text string, width int) []string {
	words := strings.Fields(text)
	var lines []string
	var current string
	for _, word := range words {
		switch {
		case current == "":
			current = word
		case len(current)+1+len(word) <= width:
			current += " " + word
		default:
			lines = append(lines, current)
			current = word
		}
	}
	if current != "" {
		lines = append(lines, current)
	}
	return lines
}
