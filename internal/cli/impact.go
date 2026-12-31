package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"sort"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

const (
	defaultImpactSectionLimit = 15
	defaultImpactContextBytes = 4 * 1024
)

// impactFlags configures the one-shot blast-radius query. It reuses the
// neighbors snapshot/caching machinery, so the shared flags carry the same
// semantics (--head vs worktree, --profile, --cache-dir, --exclude-tests).
type impactFlags struct {
	checkoutFlags
	Repo            string
	Symbol          string
	File            string
	Line            int
	Kind            string
	Format          string
	Profile         string
	Depth           int
	PathLimits      impactPathLimits
	Limit           int
	Worktree        bool
	IgnoreFile      []string
	IncludeFile     []string
	CacheDir        string
	DisableCache    bool
	ExcludeTests    bool
	MaxContextBytes int
}

// impactEntry is one affected location. Direction is "in" (points at the
// focus) or "out" (the focus points at it); Depth and Via are set for
// transitive callers; Detail carries human context such as the co-change
// evidence sentence.
type impactEntry struct {
	Endpoint  neighborEndpoint `json:"endpoint"`
	Relation  string           `json:"relation,omitempty"`
	Direction string           `json:"direction,omitempty"`
	Depth     int              `json:"depth,omitempty"`
	Via       string           `json:"via,omitempty"`
	Detail    string           `json:"detail,omitempty"`
	// CallSite is where a caller actually writes the call. `impact` is a bounded
	// overview, so it reports the LINE only and never quotes source; use
	// `neighbors --direction in` for the conditions around a call.
	CallSite *callSite `json:"call_site,omitempty"`
	// EvidenceState states how much this entry can be trusted at face value: a
	// structural fact (a sibling, or a resolved single-target relation) is
	// "confirmed"; an edge produced by inference, fan-out, or a documented
	// heuristic relation kind is "partial"; a bare name/text match or a pattern
	// the graph flagged as weak is "requires_verification" (see
	// sem.RelationEvidenceState). It never changes Relation/Detail/Endpoint —
	// it is a read of data the graph already computed, not a new judgment.
	EvidenceState sem.EvidenceState `json:"evidence_state"`

	// Evidence span and written call text, kept only to resolve CallSite after
	// the graph query. Not part of the wire format.
	callFile  string
	callStart int
	callEnd   int
	callToken string
}

// impactSection is one bounded facet of the blast radius. Total counts every
// match before the per-section entry cap; Direct/Transitive break down callers
// and In/Out break down bidirectional sections.
type impactSection struct {
	Total      int `json:"total"`
	Direct     int `json:"direct,omitempty"`
	Transitive int `json:"transitive,omitempty"`
	In         int `json:"in,omitempty"`
	Out        int `json:"out,omitempty"`
	// Tests and TestsDirect count the caller entries that are test code, before
	// the entry cap. They are included in Total/Direct/Transitive; subtract
	// them for production callers.
	Tests       int           `json:"tests,omitempty"`
	TestsDirect int           `json:"tests_direct,omitempty"`
	Entries     []impactEntry `json:"entries"`
	// EvidenceState rolls every entry in this section up to the single most cautious
	// verdict, computed over ALL matching relations before the --limit cap (an entry
	// pushed out of Entries by the cap can still make the section requires_verification).
	EvidenceState sem.EvidenceState `json:"evidence_state"`
}

type impactResponse struct {
	// quoted records the lines the source reader rewrote; the warning is
	// decided against the rendered answer (quotedRewrites.withWarning).
	quoted *quotedRewrites
	// Text groups and counts must be computed before the display limit is applied.
	textLimit          int
	FormatVersion      int               `json:"format_version"`
	RepoRoot           string            `json:"repo_root"`
	Commit             string            `json:"commit,omitempty"`
	Tree               string            `json:"tree,omitempty"`
	Profile            string            `json:"profile"`
	Query              string            `json:"query"`
	File               string            `json:"file,omitempty"`
	Line               int               `json:"line,omitempty"`
	Depth              int               `json:"depth"`
	Overlay            *sem.OverlayStats `json:"worktree_overlay,omitempty"`
	IndexCacheHit      bool              `json:"index_cache_hit"`
	IndexCacheDisabled bool              `json:"index_cache_disabled,omitempty"`
	IndexLatencyMS     int64             `json:"index_latency_ms"`
	QueryLatencyMS     int64             `json:"query_latency_ms"`
	TotalLatencyMS     int64             `json:"total_latency_ms"`
	FocusMatchesTotal  int               `json:"focus_matches_total"`
	// See neighborResponse for what these three report; impact resolves its focus through the same
	// shared resolver, so it answers a misspelled or ambiguous query the same way.
	FuzzyMatch     bool   `json:"fuzzy_match,omitempty"`
	FuzzyMatchKind string `json:"fuzzy_match_kind,omitempty"`
	// Degenerate reports that the answer carries no blast radius worth reading, with the reason. It is
	// the same verdict the text marker prints, so a JSON consumer can act on it without parsing text.
	Degenerate       bool   `json:"degenerate,omitempty"`
	DegenerateReason string `json:"degenerate_reason,omitempty"`
	// EvidenceState is the answer-wide verdict: the worst state among every section below,
	// escalated to requires_verification when the focus sits in a language the graph only
	// inventories (no call/reference resolution ran at all) or when the answer is Degenerate
	// (a zero or bundle-only blast radius is exactly the shape dynamic dispatch, reflection,
	// or generated code leaves behind — see impactEvidenceVerificationNote). It is computed
	// once, on the finished response, so text and JSON can never disagree about it.
	EvidenceState sem.EvidenceState `json:"evidence_state,omitempty"`
	// EvidenceNote explains, when EvidenceState is requires_verification, what to do about
	// it: the source/test verification path a reader should follow instead of trusting the
	// counts above as complete. Empty whenever EvidenceState is not requires_verification.
	EvidenceNote           string             `json:"evidence_note,omitempty"`
	MatchBodies            []symbolMatchBody  `json:"match_bodies,omitempty"`
	DisambiguationRequired bool               `json:"disambiguation_required"`
	Definitions            []neighborEndpoint `json:"definitions,omitempty"`
	Focus                  *neighborEndpoint  `json:"focus,omitempty"`
	// OtherFields names the first of the Python fields that share the name and
	// were left aside for its one other definition. See python_fields.go.
	OtherFields      []neighborEndpoint `json:"other_fields,omitempty"`
	OtherFieldsTotal int                `json:"other_fields_total,omitempty"`
	Container        *neighborEndpoint  `json:"container,omitempty"`
	References       *impactSection     `json:"references,omitempty"`
	Callers          impactSection      `json:"callers"`
	Callees          impactSection      `json:"callees"`
	TypeConsumers    impactSection      `json:"type_consumers"`
	Contracts        *impactSection     `json:"contracts,omitempty"`
	Proofs           *impactSection     `json:"proofs,omitempty"`
	GhostUses        *impactSection     `json:"ghost_uses,omitempty"`
	// Readers lists the code that reads the focus as a value, such as a
	// constant. It is present only when there is one.
	Readers *impactSection `json:"readers,omitempty"`
	// Needers lists symbols needing a Blood service (`needs` clause,
	// RESOURCE_DEPENDS_ON). Present only when focus.Kind == "service".
	Needers *impactSection `json:"needers,omitempty"`
	// Providers lists layers and provide sites supplying a Blood service
	// (incoming IMPLEMENTS / CONFIGURES). Present only when focus.Kind == "service".
	Providers       *impactSection         `json:"providers,omitempty"`
	DataFlows       impactSection          `json:"data_flows"`
	CoChanges       impactSection          `json:"co_changes"`
	Siblings        impactSection          `json:"siblings"`
	Importers       *impactSection         `json:"importers,omitempty"`
	Traversal       *impactPathReport      `json:"traversal,omitempty"`
	Warnings        []sem.ProviderWarning  `json:"warnings,omitempty"`
	PartialFailures []sem.PartialFailure   `json:"partial_failures"`
	Stats           sem.ProviderStats      `json:"stats"`
	Completeness    sem.CompletenessReport `json:"completeness"`
	// CompletenessScope is the query-relative reading of the diagnostics above.
	CompletenessScope completenessScope `json:"completeness_scope"`
	// SkippedMentions names files the graph could not see that contain the
	// asked-for name when no symbol matched; see sem.SkippedNameMentions.
	SkippedMentions []sem.SkippedPath `json:"skipped_mentions,omitempty"`
	// SkippedMentionsTotal counts every file that matched; SkippedMentions lists the first few.
	SkippedMentionsTotal int `json:"skipped_mentions_total,omitempty"`
	// NextSteps are follow-up commands for a JSON reader (next_steps.go).
	NextSteps []nextStep `json:"next_steps,omitempty"`
}

func runImpact(ctx context.Context, opts Options, args []string) error {
	flags, err := parseImpactFlags(args)
	if err != nil {
		return err
	}
	var diagnostics bytes.Buffer
	analysisOpts := opts
	analysisOpts.Stderr = &diagnostics
	response, err := runImpactProgress(ctx, opts.Stderr, flags.Symbol, func(ctx context.Context, report impactProgressReporter) (impactResponse, error) {
		return analyzeImpact(ctx, analysisOpts, flags, report)
	})
	if _, writeErr := io.Copy(opts.Stderr, &diagnostics); err == nil {
		err = writeErr
	}
	if err != nil {
		return err
	}
	switch flags.Format {
	case "json":
		response.NextSteps = impactNextSteps(response, flags)
		response.Warnings = response.quoted.withWarning(response.Warnings, shownJSON(response), true)
		encoder := json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout))
		encoder.SetEscapeHTML(false)
		err = encoder.Encode(response)
	case "text":
		response.Warnings = response.quoted.withWarning(response.Warnings, dryRender(func(out io.Writer) error {
			return writeImpactBounded(out, response, flags.MaxContextBytes)
		}), false)
		err = writeImpactBounded(opts.Stdout, response, flags.MaxContextBytes)
	default:
		return fmt.Errorf("impact --format must be text or json, got %q", flags.Format)
	}
	if err != nil {
		return err
	}
	// A miss or an ambiguous name is reported after the answer, which still lists the candidates.
	return symbolLookupOutcome("impact", response.Query, response.FocusMatchesTotal, response.FuzzyMatch)
}

func analyzeImpact(ctx context.Context, opts Options, flags impactFlags, report impactProgressReporter) (impactResponse, error) {
	report.update("Opening repository", "")
	ctx, repo, err := flags.resolveCheckout(ctx, opts.Env, flags.Repo)
	if err != nil {
		return impactResponse{}, err
	}
	profile, err := parseProfile(flags.Profile)
	if err != nil {
		return impactResponse{}, err
	}
	cacheDir := resolveRepoCacheDir(ctx, repo, flags.CacheDir, opts.Env.PluginDataDir)
	totalStarted := time.Now()
	indexStarted := totalStarted
	snapshotOptions := opts.snapshotOptions(profile, flags.Worktree, flags.IgnoreFile, flags.IncludeFile)
	if flags.Worktree {
		report.update("Discovering source files", "Working tree, including uncommitted changes")
	} else {
		report.update("Checking committed graph cache", "")
	}
	if report != nil {
		snapshotOptions.Progress = report.snapshot
	}
	snapshot, cacheHit, err := loadLookupSnapshot(ctx, repo, opts.Version, snapshotOptions, cacheDir, flags.DisableCache,
		impactLookupFocus(flags, repo), opts.Env.TraceLoad, opts.Stderr)
	if err != nil {
		return impactResponse{}, err
	}
	// The snapshot is loaded, so the index phase is over: read the clock before
	// opening the source reader, whose `git cat-file` spawn belongs to answering
	// the query rather than to the index-cache telemetry. See runDef.
	indexLatency := time.Since(indexStarted)
	queryStarted := time.Now()
	if cacheHit {
		report.update("Checking committed graph cache", "Cache hit; parsing and linking skipped")
	}
	report.update("Collecting impact", "Callers, dependencies, types and coupling")
	rewrites := &quotedRewrites{}
	readSource, closeSource := openSnapshotLineReaderOrDegrade(ctx, snapshot, snapshotUsesWorktree(snapshot), opts.Stderr, rewrites)
	if closeSource != nil {
		defer closeSource()
	}
	response, err := buildImpactAnalysis(ctx, snapshot, flags, readSource)
	if err != nil {
		return impactResponse{}, err
	}
	report.update("Locating caller source lines", "")
	annotateImpactCallSites(&response, readSource)
	response.quoted = rewrites
	// The verdict is computed once, on the finished response, so the text marker and the JSON fields
	// can never disagree about whether this answer was worth reading.
	if reason := impactDegenerateReason(response); reason != "" {
		response.Degenerate, response.DegenerateReason = true, reason
	}
	finalizeImpactEvidence(&response, &snapshot.Header)
	if response.FocusMatchesTotal == 0 {
		response.SkippedMentions, response.SkippedMentionsTotal = skippedMentionsIn(ctx, repo, snapshotOptions, snapshot.Header.PartialFailures, flags.Symbol, "")
	}
	response.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), response.Warnings, func() []string { return answerFilePaths(response) })
	report.update("Preparing results", "Grouping callers and tests; formatting the summary")
	queryLatency := time.Since(queryStarted)
	response.Overlay = snapshot.Overlay
	response.IndexCacheHit = cacheHit
	response.IndexCacheDisabled = cacheDir == "" || flags.DisableCache
	response.IndexLatencyMS = indexLatency.Milliseconds()
	response.QueryLatencyMS = queryLatency.Milliseconds()
	response.TotalLatencyMS = time.Since(totalStarted).Milliseconds()
	return response, nil
}

func parseImpactFlags(args []string) (impactFlags, error) {
	flags := impactFlags{
		Format: "text", Profile: "full", Depth: 2,
		Limit: defaultImpactSectionLimit, Worktree: true,
		MaxContextBytes: defaultImpactContextBytes,
		PathLimits:      defaultImpactPathLimits(),
	}
	var budgetSet bool
	for index := 0; index < len(args); index++ {
		arg := args[index]
		value := func() (string, error) {
			index++
			if index >= len(args) {
				return "", fmt.Errorf("%s requires a value", arg)
			}
			return args[index], nil
		}
		switch arg {
		case "--repo":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.Repo = item
		case "--symbol":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.Symbol = item
		case "--file":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.File = item
		case "--line":
			parsed, next, parseErr := searchPositiveIntFlag(args, index)
			if parseErr != nil {
				return flags, parseErr
			}
			flags.Line, index = parsed, next
		case "--kind":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.Kind = item
		case "--format":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.Format = item
		case "--profile":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.Profile = item
		case "--depth":
			if index+1 < len(args) && args[index+1] == "all" {
				flags.Depth = 0
				index++
				continue
			}
			parsed, next, parseErr := searchPositiveIntFlag(args, index)
			if parseErr != nil {
				return flags, parseErr
			}
			flags.Depth, index = parsed, next
		case "--max-nodes", "--max-edges", "--max-paths", "--max-path-steps":
			parsed, next, parseErr := searchPositiveIntFlag(args, index)
			if parseErr != nil {
				return flags, parseErr
			}
			budgetSet, index = true, next
			switch arg {
			case "--max-nodes":
				flags.PathLimits.MaxNodes = parsed
			case "--max-edges":
				flags.PathLimits.MaxEdges = parsed
			case "--max-paths":
				flags.PathLimits.MaxPaths = parsed
			case "--max-path-steps":
				flags.PathLimits.MaxSteps = parsed
			}
		case "--limit":
			parsed, next, parseErr := searchPositiveIntFlag(args, index)
			if parseErr != nil {
				return flags, parseErr
			}
			flags.Limit, index = parsed, next
		case "--max-context-bytes":
			parsed, next, parseErr := searchPositiveIntFlag(args, index)
			if parseErr != nil {
				return flags, parseErr
			}
			flags.MaxContextBytes, index = parsed, next
		case "--head":
			flags.Worktree = false
		case "--worktree":
			flags.Worktree = true
		case "--ignore-file":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.IgnoreFile = append(flags.IgnoreFile, item)
		case "--submodules", "--nested-repo":
			next, err := flags.parseCheckout(args, index)
			if err != nil {
				return flags, err
			}
			index = next
		case "--include-file":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.IncludeFile = append(flags.IncludeFile, item)
		case "--cache-dir":
			item, valueErr := value()
			if valueErr != nil {
				return flags, valueErr
			}
			flags.CacheDir = item
		case "--no-cache":
			flags.DisableCache = true
		case "--exclude-tests":
			flags.ExcludeTests = true
		default:
			return flags, fmt.Errorf("impact received unexpected argument %q", arg)
		}
	}
	if strings.TrimSpace(flags.Symbol) == "" {
		return flags, errors.New("impact requires --symbol")
	}
	if budgetSet && !flags.deepImpact() {
		return flags, errors.New("impact traversal budgets require --depth greater than 2 or all")
	}
	return flags, nil
}

// impactCallRelation is the callable-dependency family: like neighbors, it
// folds CONSTRUCTS into calls (constructor invocations break too), and adds
// ASYNC_CALLS because an async caller breaks the same way a sync one does.
func impactCallRelation(relationType string) bool {
	return relationType == "CALLS" || relationType == "CONSTRUCTS" || relationType == "ASYNC_CALLS"
}

func impactTypeRelation(relationType string) bool {
	return relationType == "USES_TYPE" || relationType == "PARAM_TYPE" || relationType == "RETURNS_TYPE"
}

// impactMentionDetail labels a caller entry that is a documented mention rather than a
// resolved call, so the distinction the graph already records (resolution="name_only" on a
// non-code file) survives into `impact`'s presentation instead of being discarded.
const impactMentionDetail = "doc-mention, name_only"

// impactNonCodeMention reports whether an incoming edge is a NAME-ONLY match attributed to
// a file that holds no program text — prose, serialized data, generated artifacts — or to a
// language parsed for inventory only.
//
// Both halves are required. A resolved edge from a documentation file (a doc-tool script
// living under docs/) is a real call. A name-only edge between two source files is a real,
// if lower-confidence, call. Only the conjunction — "this file cannot execute, and the
// match was lexical" — identifies a mention.
func impactNonCodeMention(relation sem.RelationRecord, endpoint neighborEndpoint, header *sem.SnapshotHeader) bool {
	if relation.Resolution != "name_only" {
		return false
	}
	if endpoint.FilePath != "" && sem.NonProgramTextPath(endpoint.FilePath) {
		return true
	}
	return header.InventoryOnlyLanguage(endpoint.Language)
}

func buildImpactResponseFromReader(
	snapshot sem.ProviderSnapshot,
	flags impactFlags,
	readSource lineReader,
) impactResponse {
	// Risk only requests the two-hop overview. Its synchronous reader
	// cannot return the traversal's context cancellation error.
	response, _ := buildImpactAnalysis(context.Background(), snapshot, flags, readSource)
	return response
}

func buildImpactAnalysis(ctx context.Context, snapshot sem.ProviderSnapshot, flags impactFlags, readSource lineReader) (impactResponse, error) {
	endpoints := make(map[string]neighborEndpoint, len(snapshot.Symbols)+len(snapshot.Externals))
	for _, file := range snapshot.Files {
		endpoints[file.ID] = endpointForFile(file)
	}
	for _, symbol := range snapshot.Symbols {
		endpoints[symbol.ID] = endpointForSymbol(symbol)
	}
	for _, external := range snapshot.Externals {
		endpoints[external.ID] = endpointForExternal(external)
	}
	markTestScopedEndpoints(endpoints, snapshot.Relations)

	ref := parseSymbolRef(flags.Symbol, flags.File, flags.Line, flags.Kind, snapshot.Header.RepoRoot, snapshotFilePaths(snapshot))
	focuses, matchTier, fuzzyMatch := resolveFocusSymbolsOrFuzzy(snapshot.Symbols, ref, symbolFuzzyCandidateLimit)
	// Within the winning exact or case-folded tier, definitions are equally
	// relevant. Sort those by location and keep other candidates in ranked order.
	direct := matchTier == symbolMatchExact || matchTier == symbolMatchCaseInsensitive
	if direct {
		sort.Slice(focuses, func(left, right int) bool {
			if focuses[left].FilePath != focuses[right].FilePath {
				return focuses[left].FilePath < focuses[right].FilePath
			}
			if focuses[left].StartLine != focuses[right].StartLine {
				return focuses[left].StartLine < focuses[right].StartLine
			}
			return focuses[left].ID < focuses[right].ID
		})
	}

	partialFailures := snapshot.Header.PartialFailures
	if partialFailures == nil {
		partialFailures = []sem.PartialFailure{}
	}
	response := impactResponse{
		FormatVersion:     1,
		RepoRoot:          snapshot.Header.RepoRoot,
		Commit:            snapshot.Header.Commit,
		Tree:              snapshot.Header.Tree,
		Profile:           snapshot.Header.Profile,
		Query:             flags.Symbol,
		File:              ref.File,
		Line:              ref.Line,
		Depth:             flags.Depth,
		FocusMatchesTotal: len(focuses),
		FuzzyMatch:        fuzzyMatch,
		FuzzyMatchKind:    fuzzyKindLabel(fuzzyMatch, matchTier),
		MatchBodies: func() []symbolMatchBody {
			if direct && len(focuses) <= 1 {
				return nil
			}
			return symbolMatchBodiesFromReader(readSource, focuses, symbolAmbiguousBodyLimit)
		}(),
		Warnings:          snapshot.Header.Warnings,
		PartialFailures:   partialFailures,
		Stats:             snapshot.Header.Stats,
		Completeness:      snapshot.Header.Completeness,
		CompletenessScope: buildCompletenessScope(snapshot, focusQueryLanguage(focuses)),
	}
	if len(focuses) == 0 {
		return response, nil
	}
	if len(focuses) > 1 {
		response.DisambiguationRequired = true
		bounded := focuses
		if flags.Limit > 0 && len(bounded) > flags.Limit {
			bounded = bounded[:flags.Limit]
		}
		for _, focus := range bounded {
			response.Definitions = append(response.Definitions, endpointForSymbol(focus))
		}
		return response, nil
	}

	focus := focuses[0]
	focusEndpoint := endpointForSymbol(focus)
	response.Focus = &focusEndpoint
	response.OtherFields, response.OtherFieldsTotal = fieldsAside(snapshot.Symbols, ref, focuses)
	// Callers come from CALLS edges only; disclose the value references they cannot
	// include. See value_refs.go.
	response.Warnings = withValueReferenceDisclosure(response.Warnings, focusEndpoint)
	// Nor can they include callers in files the graph does not parse. See inventory_mentions.go.
	response.Warnings = withInventoryMentionDisclosure(response.Warnings, snapshot, focusEndpoint, readSource)
	if focus.ContainerID != "" {
		if container, ok := endpoints[focus.ContainerID]; ok {
			response.Container = &container
		}
	}
	focusFileID := ""
	for _, file := range snapshot.Files {
		if file.Path == focus.FilePath {
			focusFileID = file.ID
			break
		}
	}

	through := impactThroughSymbols(snapshot, focus, endpoints)

	if flags.deepImpact() {
		graph, err := indexImpactPaths(ctx, snapshot, flags.ExcludeTests)
		if err != nil {
			return impactResponse{}, err
		}
		report, err := graph.traverse(ctx, focus.ID, through, endpoints, &snapshot.Header, flags)
		if err != nil {
			return impactResponse{}, err
		}
		if response.CompletenessScope.LanguageFailed > 0 {
			report.IncompleteSourceGraph = true
			report.CountsLowerBounds = true
			report.EvidenceState = sem.EvidenceRequiresVerification
		}
		response.Traversal = &report
		// Keep the existing overview independent of the traversal budgets.
		snapshot.Relations = graph.overview(focus.ID, focusFileID, impactThroughIDs(through))
		flags.Depth = 2
	}

	allowed := func(endpoint neighborEndpoint) bool {
		return !flags.ExcludeTests || !endpointIsTest(endpoint)
	}

	// One pass over the relation stream: collect the full incoming call
	// adjacency (needed for the depth-2 caller walk) and the focus-touching
	// edges for every other section on the fly.
	var contracts, proofs, ghostUses []impactEntry
	callsIn := make(map[string][]sem.RelationRecord)
	var callees, typeEntries, readerEntries, flowEntries, cochangeEntries, importEntries, neederEntries, providerEntries []impactEntry
	isServiceFocus := focus.Kind == "service" && focus.Language == "Blood"
	seenCallee := map[string]bool{}
	var references []impactEntry
	seenTouching := map[string]bool{}
	seenCochange := map[string]bool{}
	appendTouching := func(entries *[]impactEntry, relation sem.RelationRecord) {
		direction, otherID := "", ""
		switch {
		case relation.ToID == focus.ID && relation.FromID != focus.ID:
			direction, otherID = "in", relation.FromID
		case relation.FromID == focus.ID && relation.ToID != focus.ID:
			direction, otherID = "out", relation.ToID
		default:
			return
		}
		key := direction + "\x00" + relation.Type + "\x00" + otherID
		if seenTouching[key] {
			return
		}
		endpoint, ok := endpoints[otherID]
		if !ok || !allowed(endpoint) {
			return
		}
		seenTouching[key] = true
		*entries = append(*entries, impactEntry{
			Endpoint: endpoint, Relation: relation.Type, Direction: direction, Depth: 1,
			EvidenceState: sem.RelationEvidenceState(relation),
		})
	}
	for _, relation := range snapshot.Relations {
		if sem.RecursiveCall(relation) {
			continue
		}
		switch {
		case impactCallRelation(relation.Type):
			callsIn[relation.ToID] = append(callsIn[relation.ToID], relation)
			if relation.FromID == focus.ID {
				key := relation.Type + "\x00" + relation.ToID
				if seenCallee[key] {
					continue
				}
				if endpoint, ok := endpoints[relation.ToID]; ok && allowed(endpoint) {
					seenCallee[key] = true
					callees = append(callees, impactEntry{
						Endpoint: endpoint, Relation: relation.Type, Direction: "out", Depth: 1,
						EvidenceState: sem.RelationEvidenceState(relation),
					})
				}
			}
		case relation.Type == "X-ENTIRE:REFERENCES" && relation.ToID == focus.ID:
			// Documentation links share this relation but do not use a callable value.
			if (focus.Kind == "function" || focus.Kind == "method") && endpoints[relation.FromID].Language != "Markdown" {
				appendTouching(&references, relation)
			}
		case impactTypeRelation(relation.Type):
			appendTouching(&typeEntries, relation)
		case relation.Type == "DATA_FLOWS":
			appendTouching(&flowEntries, relation)
		case relation.Type == sem.ContractReference && relation.ToID == focus.ID:
			appendTouching(&contracts, relation)
		case relation.Type == sem.ProofReference && relation.ToID == focus.ID:
			appendTouching(&proofs, relation)
		case relation.Type == sem.GhostUse && relation.ToID == focus.ID:
			appendTouching(&ghostUses, relation)
		case relation.Type == "READS_FIELD" && relation.ToID == focus.ID:
			appendTouching(&readerEntries, relation)
		case relation.Type == "IMPORTS" && relation.ToID == focus.ID:
			appendTouching(&importEntries, relation)
		case isServiceFocus && relation.Type == "RESOURCE_DEPENDS_ON" && relation.ToID == focus.ID:
			appendTouching(&neederEntries, relation)
		case isServiceFocus && (relation.Type == "IMPLEMENTS" || relation.Type == "CONFIGURES") && relation.ToID == focus.ID:
			appendTouching(&providerEntries, relation)
		case relation.Type == "FILE_CHANGES_WITH" && focusFileID != "":
			otherID := ""
			if relation.FromID == focusFileID {
				otherID = relation.ToID
			} else if relation.ToID == focusFileID {
				otherID = relation.FromID
			}
			if otherID == "" || seenCochange[otherID] {
				continue
			}
			if endpoint, ok := endpoints[otherID]; ok && allowed(endpoint) {
				seenCochange[otherID] = true
				cochangeEntries = append(cochangeEntries, impactEntry{
					Endpoint: endpoint, Relation: relation.Type, Detail: relation.Reason,
					EvidenceState: sem.RelationEvidenceState(relation),
				})
			}
		}
	}

	// Breadth-first caller walk: depth 1 is direct callers, depth 2 their
	// callers. Each symbol is reported once at its shallowest depth; Via names
	// the first-seen intermediate for transitive entries.
	//
	// A name-only match on a file that holds no program text (a design document, a
	// changelog, a recorded fixture) is a MENTION of the symbol, not a call of it: the
	// document does not break when behavior changes. Such an edge is kept as a
	// direct caller — it IS evidence that the name is written down somewhere, and the
	// user may need to update the prose — but it is labelled, sorted to the end so it can
	// never displace a real caller under --limit, and NEVER traversed: expanding it a
	// second hop manufactures "callers" that do not contain the symbol's name at all.
	//
	// The first hop also starts from every symbol whose callers reach the focus
	// through it (impact_through.go): a method the focus overrides, or a member
	// of a focus type. Those callers are labelled with the symbol they go
	// through. An entry is never more certain than the weakest hop that reached
	// it, so a caller of a partial caller is at best partial. Those symbols are
	// not callers of one another: a super call or a call between members never
	// dispatches to the focus. One that calls the focus itself, or a caller of
	// it, is still listed.
	type callerNode struct {
		id     string
		name   string
		detail string
		state  sem.EvidenceState
	}
	callers := make([]impactEntry, 0)
	seenCaller := map[string]bool{focus.ID: true}
	frontier := []callerNode{{id: focus.ID, state: sem.EvidenceConfirmed}}
	throughIDs := map[string]bool{}
	for _, t := range through {
		throughIDs[t.id] = true
		frontier = append(frontier, callerNode{id: t.id, name: t.name, detail: t.detail, state: t.state})
	}
	for depth := 1; depth <= flags.Depth; depth++ {
		var next []callerNode
		for _, node := range frontier {
			for _, relation := range callsIn[node.id] {
				if seenCaller[relation.FromID] || (node.detail != "" && throughIDs[relation.FromID]) {
					continue
				}
				endpoint, ok := endpoints[relation.FromID]
				if !ok || !allowed(endpoint) {
					continue
				}
				mention := impactNonCodeMention(relation, endpoint, &snapshot.Header)
				if mention && (depth > 1 || node.detail != "") {
					// Not marked seen: a later real edge to the same node must still land.
					// A mention of a base or member names that symbol, not the focus.
					continue
				}
				seenCaller[relation.FromID] = true
				state := sem.WorstEvidenceState(node.state, sem.RelationEvidenceState(relation))
				entry := impactEntry{
					Endpoint: endpoint, Relation: relation.Type, Direction: "in", Depth: depth,
					EvidenceState: state,
				}
				// Keep the caller-body span and written call text so the call
				// LINE can replace the definition line in the answer.
				if site := exactCallSite(relation.Evidence, relation.EvidenceDropped); site != nil {
					entry.CallSite = site
				} else if callFile, callStart, callEnd, detail, ok := callEvidenceSpan(relation.Evidence); ok {
					if callFile == "" {
						callFile = endpoint.FilePath
					}
					entry.callFile, entry.callStart, entry.callEnd = callFile, callStart, callEnd
					// The callee as written is normally in the evidence detail; the
					// callee endpoint's own NAME (not its qualified name) is the
					// fallback, because that is what appears at a call site.
					entry.callToken = callTokenFromDetail(detail, endpoints[relation.ToID].Name)
				}
				if depth > 1 || node.detail != "" {
					entry.Via = node.name
				}
				if mention {
					entry.Detail = impactMentionDetail
					callers = append(callers, entry)
					continue
				}
				entry.Detail = node.detail
				callers = append(callers, entry)
				next = append(next, callerNode{id: relation.FromID, name: endpointDisplayName(endpoint), state: state})
			}
		}
		frontier = next
	}

	var siblings []impactEntry
	for _, symbol := range snapshot.Symbols {
		if symbol.ID == focus.ID {
			continue
		}
		switch {
		case focus.ContainerID != "" && symbol.ContainerID == focus.ContainerID:
			// Sibling/member is a structural fact read straight off container membership,
			// not a resolved relation the graph could have gotten wrong through dynamic
			// dispatch or reflection, so it is always Confirmed.
			siblings = append(siblings, impactEntry{
				Endpoint: endpointForSymbol(symbol), Detail: "sibling", EvidenceState: sem.EvidenceConfirmed,
			})
		case symbol.ContainerID == focus.ID:
			siblings = append(siblings, impactEntry{
				Endpoint: endpointForSymbol(symbol), Detail: "member", EvidenceState: sem.EvidenceConfirmed,
			})
		}
	}

	limit := flags.Limit
	if flags.Format == "text" {
		response.textLimit, limit = limit, 0
	}
	for _, caller := range callers {
		if endpointIsTest(caller.Endpoint) {
			response.Callers.Tests++
			if caller.Depth == 1 {
				response.Callers.TestsDirect++
			}
		}
	}
	tests, testsDirect := response.Callers.Tests, response.Callers.TestsDirect
	response.Callers = impactSectionOf(callers, limit)
	response.Callers.Tests, response.Callers.TestsDirect = tests, testsDirect
	if len(references) > 0 {
		section := impactSectionOf(references, limit)
		response.References = &section
	}
	response.Callees = impactSectionOf(callees, limit)
	response.TypeConsumers = impactSectionOf(typeEntries, limit)
	response.DataFlows = impactSectionOf(flowEntries, limit)
	optional := func(entries []impactEntry) *impactSection {
		if len(entries) == 0 {
			return nil
		}
		section := impactSectionOf(entries, limit)
		return &section
	}
	response.Contracts = optional(contracts)
	response.Proofs = optional(proofs)
	response.GhostUses = optional(ghostUses)
	if len(readerEntries) > 0 {
		readers := impactSectionOf(readerEntries, limit)
		response.Readers = &readers
	}
	response.CoChanges = impactSectionOf(cochangeEntries, limit)
	response.Siblings = impactSectionOrdered(siblings, limit, true)
	// What imports the focus, such as the files that import the package a
	// manifest's dependency record declares. Absent when nothing does.
	if len(importEntries) > 0 {
		importers := impactSectionOf(importEntries, limit)
		response.Importers = &importers
	}
	if isServiceFocus {
		if len(neederEntries) > 0 {
			needers := impactSectionOf(neederEntries, limit)
			response.Needers = &needers
		}
		if len(providerEntries) > 0 {
			providers := impactSectionOf(providerEntries, limit)
			response.Providers = &providers
		}
	}
	return response, nil
}

// annotateImpactCallSites resolves the concrete call line for every caller entry
// that carried call evidence. `impact` stays a bounded overview: it upgrades the
// LOCATION (a caller's definition line points at the wrong place in a long
// function) but never quotes source, which would blow its byte budget and push
// real sections out of the answer.
func annotateImpactCallSites(response *impactResponse, read lineReader) {
	if response == nil || read == nil {
		return
	}
	for index := range response.Callers.Entries {
		entry := &response.Callers.Entries[index]
		if entry.callFile == "" || entry.callToken == "" {
			continue
		}
		site, ok := resolveCallSite(read, entry.callFile, entry.callToken, entry.callStart, entry.callEnd)
		if !ok {
			continue
		}
		// The window and guards are the neighbors verb's job; drop them so an
		// impact JSON payload does not carry source it never renders.
		site.Window, site.WindowStart, site.WindowEnd, site.Guards = nil, 0, 0, nil
		entry.CallSite = &site
	}
}

// formatImpactEntryLocation reports a caller at its call site. Definition
// metadata remains in JSON; text needs only the location to inspect.
func formatImpactEntryLocation(entry impactEntry) string {
	path, line := entry.Endpoint.FilePath, entry.Endpoint.StartLine
	if entry.CallSite != nil {
		path, line = entry.CallSite.FilePath, entry.CallSite.Line
	}
	name := termsafe.Line(endpointDisplayName(entry.Endpoint))
	path = termsafe.Line(path)
	if path == "" {
		return name
	}
	if line <= 0 {
		return fmt.Sprintf("%s (%s)", name, path)
	}
	return fmt.Sprintf("%s (%s:%d)", name, path, line)
}

// impactSectionOf sorts entries deterministically (depth, production before
// tests, resolved before guessed, then file/line/name),
// records the pre-cap totals and direction breakdowns, and applies the
// per-section entry cap.
func impactSectionOf(entries []impactEntry, limit int) impactSection {
	return impactSectionOrdered(entries, limit, false)
}

// impactSectionOrdered is impactSectionOf, which with fieldsLast puts Python
// fields behind the entries that rank with them. The siblings ask for that:
// the cap would spend its slots on the attributes at the top of a class and
// leave its methods out.
func impactSectionOrdered(entries []impactEntry, limit int, fieldsLast bool) impactSection {
	sort.Slice(entries, func(left, right int) bool {
		// Documented mentions sort behind every resolved entry, ahead of every other
		// key: the per-section cap must spend its slots on entries that can break.
		// Only caller entries ever carry this detail, so no other section is affected.
		leftMention := entries[left].Detail == impactMentionDetail
		rightMention := entries[right].Detail == impactMentionDetail
		if leftMention != rightMention {
			return rightMention
		}
		if entries[left].Depth != entries[right].Depth {
			return entries[left].Depth < entries[right].Depth
		}
		// Relevance before position, so the cap keeps what is most likely to break: production
		// code ahead of tests, and a resolved relation ahead of a guessed one.
		if leftTest, rightTest := endpointIsTest(entries[left].Endpoint), endpointIsTest(entries[right].Endpoint); leftTest != rightTest {
			return rightTest
		}
		if leftRank, rightRank := evidenceOrder(entries[left].EvidenceState), evidenceOrder(entries[right].EvidenceState); leftRank != rightRank {
			return leftRank < rightRank
		}
		if fieldsLast {
			leftField := pythonField(entries[left].Endpoint.Kind, entries[left].Endpoint.Language)
			rightField := pythonField(entries[right].Endpoint.Kind, entries[right].Endpoint.Language)
			if leftField != rightField {
				return rightField
			}
		}
		if entries[left].Endpoint.FilePath != entries[right].Endpoint.FilePath {
			return entries[left].Endpoint.FilePath < entries[right].Endpoint.FilePath
		}
		if entries[left].Endpoint.StartLine != entries[right].Endpoint.StartLine {
			return entries[left].Endpoint.StartLine < entries[right].Endpoint.StartLine
		}
		if leftName, rightName := endpointDisplayName(entries[left].Endpoint), endpointDisplayName(entries[right].Endpoint); leftName != rightName {
			return leftName < rightName
		}
		if entries[left].Endpoint.ID != entries[right].Endpoint.ID {
			return entries[left].Endpoint.ID < entries[right].Endpoint.ID
		}
		return entries[left].Relation < entries[right].Relation
	})
	section := impactSection{Total: len(entries)}
	states := make([]sem.EvidenceState, 0, len(entries))
	for _, entry := range entries {
		switch {
		case entry.Direction == "in" && entry.Depth > 1:
			section.Transitive++
		case entry.Direction == "in":
			section.In++
			section.Direct++
		case entry.Direction == "out":
			section.Out++
		}
		states = append(states, entry.EvidenceState)
	}
	// Rolled up over every matching relation, not just the entries the --limit cap kept: an
	// entry pushed out of the visible list by the cap must still be able to make the section
	// (and therefore the whole answer) say requires_verification.
	section.EvidenceState = sem.WorstEvidenceState(states...)
	if limit > 0 && len(entries) > limit {
		entries = entries[:limit]
	}
	if entries == nil {
		entries = []impactEntry{}
	}
	section.Entries = entries
	return section
}

// writeImpactBounded prints the text explanation inside the byte budget, then
// this run's own warnings outside it (writeRunWarningLines).
func writeImpactBounded(out io.Writer, response impactResponse, budget int) error {
	answer := boundedImpactText(response, budget)
	if _, err := out.Write(answer); err != nil {
		return err
	}
	return writeRunWarningLines(out, answer, response.Warnings)
}

// boundedImpactText keeps the text explanation inside the byte budget
// (default ~4KB, agent-context-friendly). If the full render is over budget it
// re-renders with progressively tighter per-section caps, then falls back to a
// hard line-boundary truncation with an explicit marker.
func boundedImpactText(response impactResponse, budget int) []byte {
	var full bytes.Buffer
	writeImpactText(&full, response)
	// Every decision below is charged the header's reserved width, not its printed one: which
	// rendering fits, and where the hard cut lands, must not depend on how many digits the measured
	// latencies have. See agent_latency.go.
	slack := relationLatencyHeader(response.IndexCacheHit, response.IndexLatencyMS, response.QueryLatencyMS,
		response.TotalLatencyMS).slack()
	if budget <= 0 || full.Len()+slack <= budget {
		return full.Bytes()
	}
	rendered := full.Bytes()
	for _, sectionCap := range []int{8, 5, 3} {
		var reduced bytes.Buffer
		writeImpactText(&reduced, capImpactSections(response, sectionCap))
		if reduced.Len()+slack <= budget {
			return reduced.Bytes()
		}
		rendered = reduced.Bytes()
	}
	// The marker counts the lines it dropped. Its width is reserved for the largest count the
	// rendering could need, so where the cut lands does not depend on how many lines it removes.
	totalLines := bytes.Count(rendered, []byte{'\n'})
	truncationMarker := func(dropped int) string {
		return fmt.Sprintf("!output-truncated: %d of %d lines dropped; use --format json\n\n", dropped, totalLines)
	}
	reserved := len(truncationMarker(totalLines))
	if reserved >= budget {
		marker := truncationMarker(totalLines)
		return []byte(marker[:min(budget, len(marker))])
	}
	// Telemetry is last. Drop it before a hard cut so line selection cannot
	// depend on the measured latency's width.
	if footer := bytes.LastIndex(rendered, []byte("\nIndex: cache-")); footer >= 0 {
		rendered = rendered[:footer+1]
	}
	cut := -1
	if window := min(budget-reserved, len(rendered)); window > 0 {
		cut = bytes.LastIndexByte(rendered[:window], '\n')
	}
	if cut < 0 {
		cut = 0
	} else {
		cut++
	}
	dropped := totalLines - bytes.Count(rendered[:cut], []byte{'\n'})
	return append(rendered[:cut:cut], truncationMarker(dropped)...)
}

// readers returns the Readers section, empty when the focus has none.
func (response impactResponse) readers() impactSection {
	if response.Readers == nil {
		return impactSection{}
	}
	return *response.Readers
}

func (response *impactResponse) optionalSections() []*impactSection {
	return []*impactSection{response.Importers, response.Contracts, response.Proofs, response.GhostUses}
}

func capImpactSections(response impactResponse, limit int) impactResponse {
	if response.textLimit <= 0 || limit < response.textLimit {
		response.textLimit = limit
	}
	if limit > 0 && len(response.Definitions) > limit {
		response.Definitions = response.Definitions[:limit]
	}
	return response
}

func writeImpactText(out io.Writer, response impactResponse) {
	// Every section here names repository paths and symbols. See writeTextSearch.
	out = termsafe.NewWriter(out)
	fmt.Fprintln(out)
	warnings := snapshotWarnings(response.Warnings)
	scope := completenessScopeOrAll(response.CompletenessScope, warnings, response.PartialFailures, response.Stats)
	defer func() {
		writeImpactFooter(out, response, scope)
		fmt.Fprintln(out)
	}()
	if scope.LanguageFailed > 0 || len(scope.InScopeFailures) > 0 {
		writeScopedCompletenessBlock(out, scope, warnings, response.PartialFailures, response.Stats)
		fmt.Fprintln(out)
	}
	if response.FocusMatchesTotal == 0 {
		writeNoFocusMatch(out, response.Query, response.File, response.Line)
		writeSkippedMentions(out, response.Query, response.SkippedMentions, response.SkippedMentionsTotal)
		return
	}
	if response.FuzzyMatch {
		definitions := response.Definitions
		if response.Focus != nil {
			definitions = []neighborEndpoint{*response.Focus}
		}
		writeFuzzyMatchListing(out, response.Query, symbolMatchTierFromLabel(response.FuzzyMatchKind),
			definitions, response.MatchBodies)
		if response.DisambiguationRequired {
			return
		}
	} else if response.DisambiguationRequired {
		writeDisambiguationListing(out, response.Query, response.FocusMatchesTotal, response.Definitions,
			response.MatchBodies)
		return
	}

	if note := fieldsAsideNote(response.OtherFields, response.OtherFieldsTotal); note != "" {
		fmt.Fprintln(out, note)
		fmt.Fprintln(out)
	}

	if response.Traversal != nil {
		writeImpactPaths(out, response)
		response.writeReferences(out)
		return
	}

	// A degenerate answer says so in one line instead of printing zero-filled scaffolding that reads
	// like an answer. The verdict is the one computed on the finished response, so text and JSON agree.
	// See the block at the bottom of this file for the measurement.
	if response.Degenerate {
		writeImpactDegenerate(out, response, response.DegenerateReason)
		return
	}

	writeImpactOverview(out, response)
}

// writeImpactSection prints one bounded section. arrows toggles the <- / ->
// direction prefix used by the bidirectional sections.
func writeImpactSection(out io.Writer, header string, section impactSection, arrows bool) {
	fmt.Fprintf(out, "%s:\n", header)
	if len(section.Entries) == 0 {
		fmt.Fprintln(out, "- none")
		return
	}
	for _, entry := range section.Entries {
		prefix := ""
		if arrows {
			if entry.Direction == "in" {
				prefix = "<- "
			} else {
				prefix = "-> "
			}
		}
		if entry.Relation == "FILE_CHANGES_WITH" {
			// One co-change file per line: the path is a one-line value even though
			// the section around it is written through the layout-preserving wrap.
			fmt.Fprintf(out, "- %s [%s]\n", termsafe.Line(entry.Endpoint.FilePath), entry.Detail)
			continue
		}
		fmt.Fprintf(out, "- %s%s", prefix, formatImpactEntryLocation(entry))
		annotations := make([]string, 0, 4)
		if entry.CallSite != nil && entry.CallSite.AdditionalSites > 0 {
			annotations = append(annotations, additionalSitesLabel(entry.CallSite))
		}
		// CALLS is the section default, and DATA_FLOWS and IMPORTS are their
		// whole section's relation, so annotating any of them would be noise.
		if entry.Relation != "" && entry.Relation != "CALLS" && entry.Relation != "DATA_FLOWS" && entry.Relation != "IMPORTS" {
			annotations = append(annotations, entry.Relation)
		}
		if entry.Via != "" {
			annotations = append(annotations, "via "+entry.Via)
		}
		switch entry.Detail {
		case "member", impactThroughBaseDetail, impactThroughMemberDetail:
			annotations = append(annotations, entry.Detail)
		}
		if entry.Detail == impactMentionDetail {
			annotations = append(annotations, impactMentionDetail)
		}
		// Silent for Confirmed and Partial -- a resolved edge or a documented heuristic
		// (type-inferred fan-out, a heuristic relation kind) is not new information the
		// reader has to act on. Only the bare name/text match or weak-pattern match that
		// RelationEvidenceState calls RequiresVerification earns a visible flag here.
		if entry.EvidenceState == sem.EvidenceRequiresVerification {
			annotations = append(annotations, "requires_verification")
		}
		if len(annotations) > 0 {
			fmt.Fprintf(out, " [%s]", strings.Join(annotations, ", "))
		}
		fmt.Fprintln(out)
	}
	if omitted := section.Total - len(section.Entries); omitted > 0 {
		fmt.Fprintf(out, "- ... +%d more (use --format json for the full list)\n", omitted)
	}
}

// DEGENERATE IMPACT
// =================
//
// `impact` on an anchor with no relations still printed the full scaffolding: a focus line, a blast
// radius reading all zeros, and one empty section header per relation kind. Measured over 8 sessions,
// every one of the 3 retrieval-miss instances produced exactly that — briannesbitt__carbon-2752
// (`isLongYear`, 0 callers / 0 callees), prometheus (`Config.ScrapeConfigs`, 0/0/0) and three.js
// (hits only under `build/`) — and 0 of the 5 instances whose payload actually hit produced it. The
// scaffolding is expensive in the only currency that matters here: it looks like an answer, so the
// agent reads it, and the bytes are replayed on every later turn for nothing.
//
// So a degenerate result says so in ONE machine-readable line. The marker is for the caller as much as
// the reader: a harness can key on it to drop the impact payload entirely and fall back to a lean
// prefetch, which is not something it can do from "Blast radius: 0 callers, 0 callees".
const (
	// impactDegenerateMarker is the stable prefix a consumer matches on. It is a constant because a
	// harness greps for it; changing the wording after the prefix is safe, changing the prefix is not.
	impactDegenerateMarker = "IMPACT DEGENERATE"

	// impactDegenerateNoRelations is the 0/0/0 case: the graph holds the symbol but nothing reaches it
	// and it reaches nothing, so there is no blast radius to report.
	impactDegenerateNoRelations = "no callers, callees or type consumers"

	// impactDegenerateBundleOnly is the case where every hit is in built or vendored output. Such a
	// path is not a fix site: editing it is overwritten by the next build.
	impactDegenerateBundleOnly = "every relation lands in built or vendored output"
)

// impactBundlePathSegments are the directory names that mark generated or vendored output. Kept
// deliberately short and unambiguous — a false positive here suppresses a real answer, so the list
// holds only names whose contents are by definition not hand-edited.
var impactBundlePathSegments = []string{
	"/build/", "/dist/", "/vendor/", "/node_modules/", "/target/", "/out/", "/.next/", "/coverage/",
}

// impactBundlePath reports whether a path is generated or vendored output.
func impactBundlePath(filePath string) bool {
	if filePath == "" {
		return false
	}
	lower := "/" + strings.ToLower(strings.ReplaceAll(filePath, "\\", "/"))
	for _, segment := range impactBundlePathSegments {
		if strings.Contains(lower, segment) {
			return true
		}
	}
	return strings.HasSuffix(lower, ".min.js") || strings.HasSuffix(lower, ".bundle.js")
}

// impactDegenerateReason returns the reason an impact answer is degenerate, or "" when it is a real
// answer. Sections beyond the three structural ones are deliberately NOT consulted: co-change and
// sibling entries are heuristics, and a payload carrying only those has still told the caller nothing
// about what its change breaks.
func impactDegenerateReason(response impactResponse) string {
	// Value uses are direct evidence even when no call path reaches the
	// focus. Keep the bundle-only check for references in generated files.
	referenceTotal := 0
	if response.References != nil {
		referenceTotal = response.References.Total
		for _, ref := range response.References.Entries {
			if ref.Endpoint.FilePath == "" || !impactBundlePath(ref.Endpoint.FilePath) {
				return ""
			}
		}
	}
	if r := response.Traversal; r != nil {
		for _, part := range response.optionalSections() {
			if part != nil && part.Total > 0 {
				return ""
			}
		}
		if len(r.Results)+len(r.CoveringTests) == 0 {
			return "no dependency paths found within traversal limits"
		}
		return ""
	}
	if response.Focus == nil {
		// An AMBIGUOUS anchor is normally answered rather than suppressed (see FIX A in symbolref.go),
		// but not when every definition it found is generated output. That is the measured three.js
		// case: `WebGLRenderer` resolves to 7 definitions, and the ones outside src/ are copies inside
		// build/three.module.js and build/three.cjs. Listing bundle copies with their bodies would
		// spend the payload on code no patch can land in.
		if len(response.Definitions) == 0 {
			return ""
		}
		for _, definition := range response.Definitions {
			if definition.FilePath == "" || !impactBundlePath(definition.FilePath) {
				return ""
			}
		}
		return impactDegenerateBundleOnly
	}
	// The gate is callers + callees + CO-CHANGE, not callers + callees + type consumers. Turn-level
	// forensics of 12 sessions found impact asserting authority on the wrong symbol in 11 of them, and
	// the shape was always the same: a section set that is empty except for a heuristic one, printed as
	// though it were a blast radius. Co-change joins the numerator because it is the one heuristic that
	// names FILES a reader can act on; type consumers stay in it because they are structural.
	structural := referenceTotal + response.Callers.Total + response.Callees.Total +
		response.TypeConsumers.Total + response.readers().Total + response.CoChanges.Total
	for _, part := range response.optionalSections() {
		if part != nil {
			structural += part.Total
		}
	}
	if response.Needers != nil {
		structural += response.Needers.Total
	}
	if response.Providers != nil {
		structural += response.Providers.Total
	}
	if structural == 0 {
		return impactDegenerateNoRelations
	}
	// Every hit in built output, and there has to BE at least one hit — an all-empty section set is the
	// case above, not this one.
	seen := referenceTotal > 0
	sections := []impactSection{response.Callers, response.Callees, response.TypeConsumers, response.readers(), response.DataFlows}
	for _, part := range response.optionalSections() {
		if part != nil {
			sections = append(sections, *part)
		}
	}
	if response.Needers != nil {
		sections = append(sections, *response.Needers)
	}
	if response.Providers != nil {
		sections = append(sections, *response.Providers)
	}
	for _, section := range sections {
		for _, entry := range section.Entries {
			if entry.Endpoint.FilePath == "" {
				continue
			}
			seen = true
			if !impactBundlePath(entry.Endpoint.FilePath) {
				return ""
			}
		}
	}
	if seen {
		return impactDegenerateBundleOnly
	}
	return ""
}

// writeImpactDegenerate emits the marker. One line, prefix first, so a consumer can match it without
// parsing anything else, and the anchor is named so a human still knows which query it answers.
func writeImpactDegenerate(out io.Writer, response impactResponse, reason string) {
	name := response.Query
	if response.Focus != nil {
		if display := endpointDisplayName(*response.Focus); display != "" {
			name = display
		}
	}
	fmt.Fprintf(out, "%s: %s has %s\n", impactDegenerateMarker, name, reason)
	// "No callers" is exactly the answer a function used only as a value gets, so
	// the one-line verdict is the place a missing caller most needs disclosing. The
	// marker line itself is unchanged: consumers match on its prefix.
	if response.Focus != nil {
		if note := valueReferenceNote(response.Warnings, response.Focus.Name); note != "" {
			fmt.Fprintln(out, note)
		}
		if note := inventoryMentionNote(response.Warnings); note != "" {
			fmt.Fprintln(out, note)
		}
	}
	// A degenerate answer is the one a reader is most likely to mistake for
	// "nothing depends on this", so the verdict is repeated here rather than left
	// to the overview, which this path never reaches.
	if response.EvidenceState == sem.EvidenceRequiresVerification && response.EvidenceNote != "" {
		fmt.Fprintf(out, "Evidence: requires_verification -- %s\n", response.EvidenceNote)
	}
}

// EVIDENCE STATE
// ==============
//
// A "0 callers" or "bundle-only" answer and a resolved-but-heuristic edge are two different
// shades of the same problem this file otherwise treats separately (impactDegenerateReason
// above, RelationEvidenceState per entry): the graph presenting a necessarily incomplete
// static approximation as though it were the whole truth. finalizeImpactEvidence folds both
// into the one verdict a consumer actually needs — can this count be trusted as-is, or does it
// need a human/test check — computed once on the finished response so text and JSON agree.

// finalizeImpactEvidence computes the answer-wide evidence verdict and, when it lands on
// requires_verification, the guidance note that names a concrete way to check it. It runs
// AFTER impactDegenerateReason because a degenerate verdict escalates the evidence state: a
// zero or bundle-only blast radius is exactly the shape dynamic dispatch past its fan-out
// limit, reflection, or generated/vendored code leaves behind, and must not be read as a
// confirmed "nothing depends on this."
func finalizeImpactEvidence(response *impactResponse, header *sem.SnapshotHeader) {
	if response == nil || response.Focus == nil {
		return
	}
	flagged := flaggedSourceFiles(header.PartialFailures)
	// A value use gives the reader a real location to inspect, but a
	// dispatch table can invoke that function without a direct CALLS edge.
	if response.Callers.Total == 0 && response.References != nil && response.References.Total > 0 {
		response.Callers.EvidenceState = sem.EvidenceRequiresVerification
	}
	sections := []*impactSection{&response.Callers, &response.Callees, &response.TypeConsumers,
		&response.DataFlows, &response.CoChanges, &response.Siblings}
	if response.References != nil {
		sections = append(sections, response.References)
	}
	if response.Readers != nil {
		sections = append(sections, response.Readers)
	}
	for _, part := range response.optionalSections() {
		if part != nil {
			sections = append(sections, part)
		}
	}
	if response.Needers != nil {
		sections = append(sections, response.Needers)
	}
	if response.Providers != nil {
		sections = append(sections, response.Providers)
	}
	for _, section := range sections {
		for i := range section.Entries {
			entry := &section.Entries[i]
			entry.EvidenceState = capEdgeEvidence(entry.EvidenceState, flagged, response.Focus.FilePath, entry.Endpoint.FilePath)
			section.EvidenceState = sem.WorstEvidenceState(section.EvidenceState, entry.EvidenceState)
		}
	}
	worst := sem.WorstEvidenceState(
		response.Callers.EvidenceState, response.Callees.EvidenceState,
		response.TypeConsumers.EvidenceState, response.DataFlows.EvidenceState,
		response.CoChanges.EvidenceState, response.Siblings.EvidenceState,
	)
	if response.References != nil {
		worst = sem.WorstEvidenceState(worst, response.References.EvidenceState)
	}
	if response.Readers != nil {
		worst = sem.WorstEvidenceState(worst, response.Readers.EvidenceState)
	}
	for _, part := range response.optionalSections() {
		if part != nil {
			worst = sem.WorstEvidenceState(worst, part.EvidenceState)
		}
	}
	if response.Needers != nil {
		worst = sem.WorstEvidenceState(worst, response.Needers.EvidenceState)
	}
	if response.Providers != nil {
		worst = sem.WorstEvidenceState(worst, response.Providers.EvidenceState)
	}
	if r := response.Traversal; r != nil {
		worst = sem.WorstEvidenceState(worst, r.EvidenceState)
	}
	if response.Degenerate {
		worst = sem.WorstEvidenceState(worst, sem.EvidenceRequiresVerification)
	}
	worst = sem.WorstEvidenceState(worst, header.LanguageEvidenceState(response.Focus.Language))
	worst = sem.WorstEvidenceState(worst, completenessEvidenceCap(response.CompletenessScope))
	response.EvidenceState = worst
	if worst == sem.EvidenceRequiresVerification {
		name := response.Query
		if display := endpointDisplayName(*response.Focus); display != "" {
			name = display
		}
		var flaggedAt []string
		for _, section := range sections {
			for _, entry := range section.Entries {
				if entry.EvidenceState == sem.EvidenceRequiresVerification {
					flaggedAt = append(flaggedAt, endpointLocation(entry.Endpoint, entry.CallSite))
				}
			}
		}
		response.EvidenceNote = verificationNote(name, response.CompletenessScope, flaggedAt)
	}
}
