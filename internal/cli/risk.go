package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// defaultRiskMaxEntities bounds a changeset report. The command is intended to
// make a review decision promptly, not to turn one large diff into unbounded
// repeated graph traversals.
const defaultRiskMaxEntities = 5

// riskPartialFailureLimit caps how many files the graph could not fully read
// a report itemizes. The rest are counted, not listed.
const riskPartialFailureLimit = 10

type riskLevel string

const (
	riskHigh   riskLevel = "high"
	riskMedium riskLevel = "medium"
	riskLow    riskLevel = "low"
	// riskNotAssessed is a verdict withheld, never a level: the graph had no
	// relationship evidence it could have judged the change by.
	riskNotAssessed riskLevel = "not_assessed"
)

type riskFlags struct {
	Repo        string
	Base        string
	Head        string
	Checkpoint  string
	Format      string
	Profile     string
	MaxEntities int
	// MergeBase compares Head with the merge base of Base and Head: --merge-base or A...B.
	MergeBase bool
	// IgnoreFiles and IncludeFiles shape both the semantic diff and the graph
	// snapshot the impact evidence is read from.
	IgnoreFiles  []string
	IncludeFiles []string
	// FailOn and MaxDependents are the optional gate: the command still
	// writes the whole report, then exits ExitThreshold when either is
	// exceeded. FailOn is empty and MaxDependents negative when unset.
	FailOn        riskLevel
	MaxDependents int
}

// riskEvidence counts production callers only: a test that calls the changed
// symbol is a way to verify the change, not something it can break, so tests
// are counted and listed separately and never raise the risk level.
type riskEvidence struct {
	DirectCallers     int `json:"direct_callers"`
	TransitiveCallers int `json:"transitive_callers"`
	TestCallers       int `json:"test_callers"`
	TypeConsumers     int `json:"type_consumers"`
	// IncomingTypeConsumers counts only the symbols that use the entity as a
	// type. TypeConsumers is the whole type section, which also counts the
	// types the entity itself uses.
	IncomingTypeConsumers int                `json:"incoming_type_consumers"`
	Callees               int                `json:"callees"`
	TopCallers            []neighborEndpoint `json:"top_callers"`
	TopTestCallers        []neighborEndpoint `json:"top_test_callers,omitempty"`
}

type riskEntry struct {
	Name       string `json:"name"`
	Kind       string `json:"kind"`
	ChangeType string `json:"change_type"`
	FilePath   string `json:"file_path,omitempty"`
	// Generated marks an entity in a file diff labelled as generated code.
	Generated       bool         `json:"generated,omitempty"`
	StartLine       int          `json:"start_line,omitempty"`
	DependentsCount int          `json:"dependents_count"`
	Level           riskLevel    `json:"level"`
	Evidence        riskEvidence `json:"graph_evidence"`
	Tests           []string     `json:"affected_tests"`
	Inference       string       `json:"inference"`
	Limitations     []string     `json:"limitations,omitempty"`
	// GraphResolved reports that Evidence was read from the graph for this
	// entity, so its counts are measurements rather than zeros.
	GraphResolved bool `json:"graph_resolved"`
}

type riskReport struct {
	FormatVersion int       `json:"format_version"`
	Base          string    `json:"base,omitempty"`
	Head          string    `json:"head,omitempty"`
	Checkpoint    string    `json:"checkpoint,omitempty"`
	OverallRisk   riskLevel `json:"overall_risk"`
	// NotAssessedReason says why OverallRisk is not_assessed: nothing in the
	// changeset gave the graph relationship evidence to judge it by.
	NotAssessedReason string `json:"not_assessed_reason,omitempty"`
	EntitiesChanged   int    `json:"entities_changed"`
	// EntitiesAnalyzed counts entities whose risk was assessed; an entity in a
	// language the graph only inventories is counted in EntitiesNotAssessed.
	EntitiesAnalyzed    int                   `json:"entities_analyzed"`
	EntitiesNotAssessed int                   `json:"entities_not_assessed,omitempty"`
	EntitiesSkipped     int                   `json:"entities_skipped,omitempty"`
	Entries             []riskEntry           `json:"entries"`
	RecommendedTests    []string              `json:"recommended_tests"`
	Warnings            []sem.ProviderWarning `json:"warnings,omitempty"`
	// PartialFailures names the files the graph could not fully read, once
	// per report and whatever the size of the diff, capped at
	// riskPartialFailureLimit; PartialFailuresOmitted counts the rest.
	// PartialFailureScope is "entities" when a failure could hold a caller
	// or consumer of an assessed entity (those entities say so), and
	// "repository" when none could.
	PartialFailures        []sem.PartialFailure `json:"partial_failures"`
	PartialFailuresOmitted int                  `json:"partial_failures_omitted,omitempty"`
	PartialFailureScope    string               `json:"partial_failure_scope,omitempty"`
	Limitations            []string             `json:"limitations,omitempty"`
	// Gate is present only when --fail-on or --max-dependents was given.
	Gate *riskGate `json:"gate,omitempty"`
}

func parseRiskFlags(args []string) (riskFlags, error) {
	flags := riskFlags{Base: "HEAD~1", Head: "HEAD", Format: "text", Profile: "full", MaxEntities: defaultRiskMaxEntities, MaxDependents: -1}
	baseSet, headSet, rangeSet := false, false, false
	for i := 0; i < len(args); i++ {
		arg := args[i]
		value := func() (string, error) {
			i++
			if i >= len(args) {
				return "", fmt.Errorf("%s requires a value", arg)
			}
			return args[i], nil
		}
		switch arg {
		case "--repo":
			item, err := value()
			if err != nil {
				return flags, err
			}
			flags.Repo = item
		case "--base":
			item, err := value()
			if err != nil {
				return flags, err
			}
			if err := validateRevision("--base", item); err != nil {
				return flags, err
			}
			flags.Base, baseSet = item, true
		case "--head":
			item, err := value()
			if err != nil {
				return flags, err
			}
			if err := validateRevision("--head", item); err != nil {
				return flags, err
			}
			flags.Head, headSet = item, true
		case "--checkpoint":
			item, err := value()
			if err != nil {
				return flags, err
			}
			if strings.TrimSpace(item) == "" {
				return flags, errors.New("--checkpoint requires a value")
			}
			flags.Checkpoint = item
		case "--format":
			item, err := value()
			if err != nil {
				return flags, err
			}
			flags.Format = item
		case "--profile":
			item, err := value()
			if err != nil {
				return flags, err
			}
			flags.Profile = item
		case "--ignore-file":
			item, err := value()
			if err != nil {
				return flags, err
			}
			flags.IgnoreFiles = append(flags.IgnoreFiles, item)
		case "--include-file":
			item, err := value()
			if err != nil {
				return flags, err
			}
			flags.IncludeFiles = append(flags.IncludeFiles, item)
		case "--max-entities":
			item, err := value()
			if err != nil {
				return flags, err
			}
			count, parseErr := strconv.Atoi(item)
			if parseErr != nil || count <= 0 {
				return flags, fmt.Errorf("--max-entities requires a positive integer, got %q", item)
			}
			flags.MaxEntities = count
		case "--fail-on":
			item, err := value()
			if err != nil {
				return flags, err
			}
			level := riskLevel(item)
			if level != riskLow && level != riskMedium && level != riskHigh {
				return flags, fmt.Errorf("risk --fail-on must be low, medium or high, got %q", item)
			}
			flags.FailOn = level
		case "--max-dependents":
			item, err := value()
			if err != nil {
				return flags, err
			}
			count, parseErr := strconv.Atoi(item)
			if parseErr != nil || count < 0 {
				return flags, fmt.Errorf("--max-dependents requires a non-negative integer, got %q", item)
			}
			flags.MaxDependents = count
		case "--merge-base":
			flags.MergeBase = true
		default:
			base, head, mergeBase, isRange := splitRevisionRange(arg)
			if !isRange {
				return flags, fmt.Errorf("risk received unexpected argument %q", arg)
			}
			if rangeSet || baseSet || headSet {
				return flags, errors.New("risk accepts one BASE..HEAD range, which cannot be combined with --base or --head")
			}
			flags.MergeBase = flags.MergeBase || mergeBase
			if err := validateRevision("range base", base); err != nil {
				return flags, err
			}
			if err := validateRevision("range head", head); err != nil {
				return flags, err
			}
			flags.Base, flags.Head, rangeSet = base, head, true
		}
	}
	if rangeSet && (baseSet || headSet) {
		return flags, errors.New("risk accepts one BASE..HEAD range, which cannot be combined with --base or --head")
	}
	if flags.Checkpoint != "" && (baseSet || headSet || rangeSet || flags.MergeBase) {
		return flags, errors.New("risk --checkpoint cannot be combined with --base, --head, --merge-base or a range")
	}
	if flags.Format != "text" && flags.Format != "json" && flags.Format != "markdown" {
		return flags, fmt.Errorf("risk --format must be text, json or markdown, got %q", flags.Format)
	}
	return flags, nil
}

func runRisk(ctx context.Context, opts Options, args []string) error {
	flags, err := parseRiskFlags(args)
	if err != nil {
		return err
	}
	repo, err := resolveRepo(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	if err := requireRangeRepoRoot(ctx, repo, "risk"); err != nil {
		return err
	}
	profile, err := parseProfile(flags.Profile)
	if err != nil {
		return err
	}

	var diff sem.Result
	headLabel := flags.Head
	if flags.Checkpoint != "" {
		diff, err = sem.AnalyzeCheckpointWithOptions(ctx, repo, flags.Checkpoint, sem.AnalyzeOptions{
			IgnoreFiles:  flags.IgnoreFiles,
			IncludeFiles: flags.IncludeFiles,
		})
	} else {
		var compared comparison
		compared, err = resolveComparison(ctx, repo, flags.Base, flags.Head, flags.MergeBase)
		if err != nil {
			return err
		}
		flags.Base, flags.Head, headLabel = compared.base, compared.head, compared.displayHead()
		// Match the normal diff command's default budget. The report preserves
		// the semantic diff's explicit budget warning rather than silently
		// treating a partial result as a complete changeset.
		diff, err = sem.AnalyzeGitRangeWithOptions(ctx, repo, flags.Base, flags.Head, nil, sem.AnalyzeOptions{
			MaxDuration:  time.Duration(defaultMaxSeconds) * time.Second,
			IgnoreFiles:  flags.IgnoreFiles,
			IncludeFiles: flags.IncludeFiles,
		})
		if err == nil && len(compared.notes) > 0 {
			diff.Warnings = append(append([]sem.ProviderWarning(nil), compared.notes...), diff.Warnings...)
		}
	}
	if err != nil {
		return err
	}
	// A range describes committed trees, so build the same committed current-tree
	// view used by normal head-mode graph queries. A non-HEAD range is still
	// reported honestly; symbol resolution may be incomplete if its head is not
	// the checkout's current committed tree.
	snapshot, _, err := sem.LoadOrBuildProviderSnapshot(ctx, repo, opts.Version, sem.ProviderSnapshotOptions{
		MaxParseBytes: opts.maxParseBytes,
		NoNetwork:     true,
		Profile:       profile,
		IgnoreFiles:   flags.IgnoreFiles,
		IncludeFiles:  flags.IncludeFiles,
	}, resolveRepoCacheDir(ctx, repo, "", opts.Env.PluginDataDir), false)
	if err != nil {
		return err
	}
	readSource, closeSource := openSnapshotLineReaderOrDegrade(ctx, snapshot, false, opts.Stderr, nil)
	if closeSource != nil {
		defer closeSource()
	}
	evidenceAvailable, evidenceLimitation := riskEvidenceMatchesHead(ctx, repo, flags.Head, snapshot)
	report := buildRiskReport(diff, snapshot, flags, readSource, evidenceAvailable, evidenceLimitation)
	if flags.Checkpoint != "" {
		report.Checkpoint = flags.Checkpoint
		report.Limitations = append(report.Limitations, "checkpoint impact evidence is resolved against the current committed checkout; verify it if the checkpoint commit is not checked out")
	} else {
		report.Base, report.Head = flags.Base, headLabel
	}
	if profile != sem.ProfileFull {
		report.Limitations = append(report.Limitations, "the selected graph profile may omit relationship families; use --profile full for the most complete risk evidence")
	}
	gateErr := applyRiskGate(&report, flags)
	var writeErr error
	switch flags.Format {
	case "json":
		encoder := json.NewEncoder(termsafe.NewJSONWriter(opts.Stdout))
		encoder.SetEscapeHTML(false)
		writeErr = encoder.Encode(report)
	case "text":
		writeErr = writeRiskText(opts.Stdout, report)
	case "markdown":
		writeErr = writeRiskMarkdown(opts.Stdout, report)
	default:
		return fmt.Errorf("risk --format must be text, json or markdown, got %q", flags.Format)
	}
	if writeErr != nil {
		return writeErr
	}
	return gateErr
}

// riskEvidenceMatchesHead prevents a range from being paired with graph data
// from another committed tree. Provider snapshots can only describe the
// current checkout, so a non-current --head must not borrow its callers or
// type consumers as evidence.
func riskEvidenceMatchesHead(ctx context.Context, repo, head string, snapshot sem.ProviderSnapshot) (bool, string) {
	if snapshot.Header.Tree == "" {
		return false, "graph evidence was omitted because the current committed snapshot has no tree provenance"
	}
	requestedTree, err := gitutil.RevParse(ctx, repo, head+"^{tree}")
	if err != nil {
		return false, "graph evidence was omitted because the requested --head tree could not be resolved against the current committed snapshot"
	}
	if requestedTree != snapshot.Header.Tree {
		return false, "graph evidence was omitted because the requested --head is not the current committed checkout; check out that revision before analyzing its callers or type consumers"
	}
	return true, ""
}

type riskChangedEntity struct {
	change sem.EntityChange
	path   string
	// language is the changed file's language. An inventory-only language
	// has declarations but no resolved relations, so its risk is not assessed.
	language   string
	assessable bool
	generated  bool
}

// riskChangeSeverity orders the entities that the per-entity impact analysis will
// actually be spent on. That analysis is the expensive step --max-entities exists
// to bound, so its evidence (DirectCallers, TypeConsumers) is not available here:
// whatever this function ranks on decides which entities ever get measured.
//
// It must not lead with DependentsCount. That is sem's SHORT-NAME reference count
// (internal/sem/dependents.go: referenceName -> shortEntityName), so a struct
// field named err or n keys the same bucket as every other err in the repository
// and scores in the hundreds, while a distinctively named exported function with
// forty real callers scores low. Leading with it inverted the report: the cheap
// collision-prone signal chose the subjects for the accurate one, and on a large
// changeset the default cap of 5 was spent entirely on name collisions while
// every removal and signature change was dropped unmeasured.
//
// Change type is exact, free and causal, so it leads instead. Removing or
// re-signing an entity is what breaks a caller; changing a body can change
// behaviour for existing callers; adding one cannot break anything that already
// compiles. DependentsCount stays as a weak tiebreak WITHIN a severity band,
// where a collision can no longer evict a whole class of change.
func riskChangeSeverity(change sem.EntityChange) int {
	switch change.Type {
	case "removed":
		return 4
	case "signature_changed":
		return 3
	case "renamed":
		return 2
	case "body_changed", "decoration_changed":
		return 1
	default:
		// "added", and anything a newer sem emits that this build does not rank.
		return 0
	}
}

func buildRiskReport(diff sem.Result, snapshot sem.ProviderSnapshot, flags riskFlags, readSource lineReader, evidenceAvailable bool, evidenceLimitation string) riskReport {
	report := riskReport{FormatVersion: 1, OverallRisk: riskLow, Entries: []riskEntry{}, RecommendedTests: []string{}, PartialFailures: []sem.PartialFailure{}, Warnings: append([]sem.ProviderWarning{}, diff.Warnings...)}
	report.Warnings = append(report.Warnings, snapshot.Header.Warnings...)
	if !evidenceAvailable && evidenceLimitation != "" {
		report.Limitations = append(report.Limitations, evidenceLimitation)
	}
	semantic := map[string]bool{}
	for _, language := range sem.Capabilities().SemanticLanguages {
		semantic[language] = true
	}
	var changes []riskChangedEntity
	generated := sem.GeneratedFiles(diff.Warnings)
	for _, file := range diff.Files {
		// An unknown language keeps the historical behaviour: assess it.
		assessable := file.Language == "" || semantic[file.Language]
		for _, change := range file.Changes {
			path := change.NewPath
			if path == "" {
				path = file.Path
			}
			if path == "" {
				path = change.OldPath
			}
			changes = append(changes, riskChangedEntity{change: change, path: path, language: file.Language, assessable: assessable, generated: generated[file.Path]})
		}
	}
	report.EntitiesChanged = len(changes)
	sort.SliceStable(changes, func(i, j int) bool {
		left, right := changes[i], changes[j]
		// Spend the entity cap on changes the graph can judge.
		if left.assessable != right.assessable {
			return left.assessable
		}
		if ls, rs := riskChangeSeverity(left.change), riskChangeSeverity(right.change); ls != rs {
			return ls > rs
		}
		if left.change.DependentsCount != right.change.DependentsCount {
			return left.change.DependentsCount > right.change.DependentsCount
		}
		if left.path != right.path {
			return left.path < right.path
		}
		return left.change.Name < right.change.Name
	})
	if len(changes) > flags.MaxEntities {
		report.EntitiesSkipped = len(changes) - flags.MaxEntities
		changes = changes[:flags.MaxEntities]
		report.Limitations = append(report.Limitations, fmt.Sprintf("analysis is capped at %d entities; %d entity changes were skipped, ordered by change type (removals and signature changes first) and then by a short-name dependent count that can collide on common names", flags.MaxEntities, report.EntitiesSkipped))
	}
	tests := map[string]bool{}
	notAssessedLanguages := map[string]bool{}
	failures := newRiskFailureScope(snapshot)
	for _, item := range changes {
		entry := buildRiskEntry(snapshot, item, readSource, evidenceAvailable, evidenceLimitation)
		// Scope the failures even without evidence, so the report does not
		// call them repository-wide; the entry's own limitation already says
		// that no graph evidence was used.
		if entry.Level != riskNotAssessed {
			if files := failures.applicableTo(item.path, item.language); len(files) > 0 && evidenceAvailable {
				entry.Limitations = append(entry.Limitations, riskEntryFailureLimitation(files))
			}
		}
		for _, test := range entry.Tests {
			tests[test] = true
		}
		if entry.Level == riskNotAssessed {
			report.EntitiesNotAssessed++
			notAssessedLanguages[item.language] = true
		} else {
			report.EntitiesAnalyzed++
		}
		report.Entries = append(report.Entries, entry)
	}
	for test := range tests {
		report.RecommendedTests = append(report.RecommendedTests, test)
	}
	sort.Strings(report.RecommendedTests)
	report.OverallRisk = classifyChangesetRisk(report.Entries)
	languages := sortedSetKeys(notAssessedLanguages)
	switch {
	case report.EntitiesAnalyzed > 0:
		if report.EntitiesNotAssessed > 0 {
			report.Limitations = append(report.Limitations, fmt.Sprintf("%d changed entit%s in %s %s not assessed: the graph inventories these languages but resolves no callers in them", report.EntitiesNotAssessed, pluralY(report.EntitiesNotAssessed), strings.Join(languages, ", "), wasWere(report.EntitiesNotAssessed)))
		}
	case len(diff.Files) == 0:
		report.OverallRisk = riskNotAssessed
		// diff.Files holds only analyzed files; a skipped one is a warning.
		if skipped := skippedRiskFiles(diff.Warnings); skipped > 0 {
			report.NotAssessedReason = fmt.Sprintf("%d changed file%s %s skipped because Entire Graph does not analyze %s (listed as changed, not analysed)", skipped, plural(skipped), wasWere(skipped), itThem(skipped))
		} else {
			report.NotAssessedReason = "no files changed between base and head"
		}
	case report.EntitiesChanged == 0:
		report.OverallRisk = riskNotAssessed
		verb := "contain"
		if len(diff.Files) == 1 {
			verb = "contains"
		}
		report.NotAssessedReason = fmt.Sprintf("%d changed file%s %s no entities Entire Graph parses", len(diff.Files), plural(len(diff.Files)), verb)
	default:
		report.OverallRisk = riskNotAssessed
		report.NotAssessedReason = fmt.Sprintf("every changed entity is in a language Entire Graph inventories but does not resolve callers in (%s)", strings.Join(languages, ", "))
	}
	failures.report(&report)
	if report.EntitiesChanged == 0 {
		report.Limitations = append(report.Limitations, "no semantic entity changes were detected")
	}
	return report
}

func buildRiskEntry(snapshot sem.ProviderSnapshot, item riskChangedEntity, readSource lineReader, evidenceAvailable bool, evidenceLimitation string) riskEntry {
	change := item.change
	name := change.NewName
	if name == "" {
		name = change.Name
	}
	if name == "" {
		name = change.OldName
	}
	line := change.AfterStartLine
	if line == 0 {
		line = change.BeforeStartLine
	}
	entry := riskEntry{Name: name, Kind: change.Kind, ChangeType: change.Type, FilePath: item.path, Generated: item.generated, StartLine: line, DependentsCount: change.DependentsCount, Tests: []string{}}
	if !item.assessable {
		entry.Level = riskNotAssessed
		entry.Inference = fmt.Sprintf("%s is inventory-only: the graph records its declarations but resolves no callers, so no risk was inferred.", item.language)
		return entry
	}
	if !evidenceAvailable {
		entry.Limitations = append(entry.Limitations, evidenceLimitation)
		entry.Level = classifyEntityRisk(change, riskEvidence{})
		entry.Inference = riskInference(change, entry.Level, riskEvidence{})
		return entry
	}
	impact := buildImpactResponseFromReader(snapshot, impactFlags{Symbol: name, File: item.path, Line: line, Kind: change.Kind, Depth: 2, Limit: defaultImpactSectionLimit}, readSource)
	if impact.Focus == nil || impact.DisambiguationRequired {
		if impact.DisambiguationRequired {
			entry.Limitations = append(entry.Limitations, "graph symbol resolution is ambiguous; no blast radius was inferred")
		} else {
			entry.Limitations = append(entry.Limitations, "changed symbol is absent from the current graph snapshot (commonly an added, removed, or non-current-range entity)")
		}
		entry.Level = classifyEntityRisk(change, riskEvidence{})
		entry.Inference = riskInference(change, entry.Level, riskEvidence{})
		return entry
	}
	annotateImpactCallSites(&impact, readSource)
	evidence := riskEvidence{
		DirectCallers: impact.Callers.Direct - impact.Callers.TestsDirect, TransitiveCallers: impact.Callers.Transitive - (impact.Callers.Tests - impact.Callers.TestsDirect),
		TestCallers: impact.Callers.Tests, TypeConsumers: impact.TypeConsumers.Total, IncomingTypeConsumers: riskIncomingTypeConsumers(snapshot, impact.Focus.ID), Callees: impact.Callees.Total, TopCallers: []neighborEndpoint{},
	}
	for _, caller := range impact.Callers.Entries {
		if endpointIsTest(caller.Endpoint) {
			evidence.TopTestCallers = append(evidence.TopTestCallers, caller.Endpoint)
		} else {
			evidence.TopCallers = append(evidence.TopCallers, caller.Endpoint)
		}
	}
	entry.Evidence = evidence
	entry.GraphResolved = true
	entry.Tests = collectAffectedTests(impact)
	// The short-name dependent count cannot tell test code from production
	// code. Discount the direct callers the graph resolved to tests, so a
	// symbol only tests call is not raised by their references.
	classified := change
	classified.DependentsCount = max(0, change.DependentsCount-impact.Callers.TestsDirect)
	entry.Level = classifyEntityRisk(classified, evidence)
	entry.Inference = riskInference(classified, entry.Level, evidence)
	if impact.Degenerate {
		entry.Limitations = append(entry.Limitations, impact.DegenerateReason)
	}
	return entry
}

// riskIncomingTypeConsumers counts the distinct production symbols that use
// the focus as a type (USES_TYPE, PARAM_TYPE or RETURNS_TYPE pointing at it).
// The impact section counts relations in both directions, so a function that
// merely takes a type would count that type, and one consumer with three
// type relations would count three times. A relation whose source is not a
// known symbol is not counted, nor is test code: a conventional test path, or
// a symbol that is test code or test support by scope (a helper in a Rust
// #[cfg(test)] module, see sem.TestScopedSymbolIDs), which a path check
// cannot see.
func riskIncomingTypeConsumers(snapshot sem.ProviderSnapshot, focusID string) int {
	sources := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.ToID == focusID && relation.FromID != focusID && impactTypeRelation(relation.Type) {
			sources[relation.FromID] = true
		}
	}
	if len(sources) == 0 {
		return 0
	}
	scoped := sem.TestScopedSymbolIDs(snapshot.Relations)
	count := 0
	for _, symbol := range snapshot.Symbols {
		if !sources[symbol.ID] {
			continue
		}
		if _, test := scoped[symbol.ID]; test || endpointIsTest(endpointForSymbol(symbol)) {
			continue
		}
		count++
	}
	return count
}

// riskFailureScope decides which of the snapshot's partial failures can affect
// a changed entity's evidence. A failed file can hold a caller or consumer of
// the entity when it is in a language that resolves into the entity's own, or
// when a relation joins it to the entity's file. Anything the scope cannot
// place (no file, a snapshot-wide failure, an unknown language) applies to
// every entity, the safe direction.
type riskFailureScope struct {
	failures       []sem.PartialFailure
	languageByPath map[string]string
	related        map[[2]string]bool
	applied        map[string]bool
}

func newRiskFailureScope(snapshot sem.ProviderSnapshot) *riskFailureScope {
	scope := &riskFailureScope{languageByPath: map[string]string{}, related: map[[2]string]bool{}, applied: map[string]bool{}}
	failed := map[string]bool{}
	for _, failure := range snapshot.Header.PartialFailures {
		scope.failures = append(scope.failures, failure)
		failed[filepath.ToSlash(failure.FilePath)] = true
	}
	if len(scope.failures) == 0 {
		return scope
	}
	pathByID := make(map[string]string, len(snapshot.Files)+len(snapshot.Symbols))
	for _, file := range snapshot.Files {
		path := filepath.ToSlash(file.Path)
		scope.languageByPath[path] = file.Language
		pathByID[file.ID] = path
	}
	for _, symbol := range snapshot.Symbols {
		pathByID[symbol.ID] = filepath.ToSlash(symbol.FilePath)
	}
	for _, external := range snapshot.Externals {
		if external.FilePath != "" {
			pathByID[external.ID] = filepath.ToSlash(external.FilePath)
		}
	}
	for _, relation := range snapshot.Relations {
		from, to := pathByID[relation.FromID], pathByID[relation.ToID]
		if from == "" || to == "" || from == to || !failed[from] && !failed[to] {
			continue
		}
		scope.related[riskFilePair(from, to)] = true
	}
	return scope
}

func riskFilePair(left, right string) [2]string {
	if right < left {
		left, right = right, left
	}
	return [2]string{left, right}
}

// applicableTo returns the failed files that can affect an entity in path,
// written in language, and remembers them for the report-level scope.
func (scope *riskFailureScope) applicableTo(path, language string) []string {
	path = filepath.ToSlash(path)
	if known := scope.languageByPath[path]; known != "" {
		language = known
	}
	var files []string
	seen := map[string]bool{}
	for _, failure := range scope.failures {
		failed := filepath.ToSlash(failure.FilePath)
		failedLanguage := failure.Language
		if failedLanguage == "" {
			failedLanguage = scope.languageByPath[failed]
		}
		applies := failed == "" || failure.EffectScope == "snapshot" || failed == path ||
			language == "" || failedLanguage == "" ||
			sem.LanguagesMayShareRelations(failedLanguage, language) ||
			scope.related[riskFilePair(path, failed)]
		if !applies {
			continue
		}
		label := failed
		if label == "" {
			label = failure.Code
		}
		scope.applied[label] = true
		if !seen[label] {
			seen[label] = true
			files = append(files, label)
		}
	}
	return files
}

func riskEntryFailureLimitation(files []string) string {
	shown := files
	if len(shown) > 3 {
		shown = shown[:3]
	}
	text := fmt.Sprintf("graph evidence may be incomplete: %d file%s the graph could not fully read can hold a caller or consumer of it (%s", len(files), plural(len(files)), strings.Join(shown, ", "))
	if more := len(files) - len(shown); more > 0 {
		text += fmt.Sprintf(", and %d more", more)
	}
	return text + "; listed under PARTIAL FAILURES or WARNINGS)"
}

// report lists the failures once and says whether any entity depends on them.
func (scope *riskFailureScope) report(report *riskReport) {
	if len(scope.failures) == 0 {
		return
	}
	shown := scope.failures
	if len(shown) > riskPartialFailureLimit {
		shown = shown[:riskPartialFailureLimit]
	}
	report.PartialFailures = append(report.PartialFailures, shown...)
	report.PartialFailuresOmitted = len(scope.failures) - len(shown)
	if len(scope.applied) > 0 {
		report.PartialFailureScope = "entities"
		report.Limitations = append(report.Limitations, fmt.Sprintf("the graph could not fully read %d file%s (listed under PARTIAL FAILURES or WARNINGS); some can hold callers or consumers of the changed entities", len(scope.failures), plural(len(scope.failures))))
		return
	}
	report.PartialFailureScope = "repository"
}

// classifyEntityRisk is deliberately deterministic and conservative. Graph
// counts are evidence; the verdict below is the tool's inference from them.
func classifyEntityRisk(change sem.EntityChange, evidence riskEvidence) riskLevel {
	if evidence.DirectCallers >= 10 || evidence.TypeConsumers >= 10 || (change.Type == "signature_changed" && evidence.DirectCallers >= 5) || (change.Type == "removed" && change.DependentsCount >= 5) {
		return riskHigh
	}
	if evidence.DirectCallers > 0 || evidence.TypeConsumers > 0 || change.Type == "signature_changed" || change.Type == "removed" {
		return riskMedium
	}
	// Short-name references alone do not raise the risk of an addition.
	if change.DependentsCount > 0 && change.Type != "added" {
		return riskMedium
	}
	return riskLow
}

// classifyChangesetRisk ignores not-assessed entries; buildRiskReport withholds
// the overall level when no entry was assessed at all.
func classifyChangesetRisk(entries []riskEntry) riskLevel {
	level := riskLow
	for _, entry := range entries {
		if entry.Level == riskHigh {
			return riskHigh
		}
		if entry.Level == riskMedium {
			level = riskMedium
		}
	}
	return level
}

func collectAffectedTests(impact impactResponse) []string {
	seen := map[string]bool{}
	collect := func(section impactSection) {
		for _, item := range section.Entries {
			if endpointIsTest(item.Endpoint) && !item.Endpoint.TestSupport {
				seen[item.Endpoint.FilePath] = true
			}
		}
	}
	collect(impact.Callers)
	collect(impact.CoChanges)
	tests := make([]string, 0, len(seen))
	for path := range seen {
		tests = append(tests, path)
	}
	sort.Strings(tests)
	return tests
}

func riskInference(change sem.EntityChange, level riskLevel, evidence riskEvidence) string {
	if evidence.DirectCallers > 0 || evidence.TypeConsumers > 0 {
		return fmt.Sprintf("%s change with %d direct graph caller%s and %d type consumer%s → %s risk.", change.Type, evidence.DirectCallers, plural(evidence.DirectCallers), evidence.TypeConsumers, plural(evidence.TypeConsumers), strings.ToUpper(string(level)))
	}
	if change.Type == "added" && change.DependentsCount > 0 {
		return fmt.Sprintf("Addition has %d short-name reference%s and no confirmed callers or type consumers → %s risk.", change.DependentsCount, plural(change.DependentsCount), strings.ToUpper(string(level)))
	}
	if change.DependentsCount > 0 {
		return fmt.Sprintf("%s change has %d semantic-diff dependent%s but no resolved current-snapshot callers → %s risk.", change.Type, change.DependentsCount, plural(change.DependentsCount), strings.ToUpper(string(level)))
	}
	return fmt.Sprintf("%s change has no resolved graph callers or dependents → %s risk.", change.Type, strings.ToUpper(string(level)))
}

// skippedRiskFiles counts the changed files the diff skipped, which it reports
// as warnings rather than as files: those with no parser, and those outside the
// graph index such as lockfiles, including the ones the diff counted without
// naming. An inventory-only file was compared by declaration and is not counted.
func skippedRiskFiles(warnings []sem.ProviderWarning) int {
	paths := map[string]bool{}
	for _, warning := range warnings {
		if warning.FilePath == "" {
			continue
		}
		if warning.Code == "W_UNSUPPORTED_FILE" || (warning.Code == sem.ChangedNotAnalyzedCode && sem.IsFileSkipped(warning)) {
			paths[warning.FilePath] = true
		}
	}
	_, unnamed := sem.ChangedNotAnalyzedOmitted(warnings)
	return len(paths) + unnamed
}

func wasWere(count int) string {
	if count == 1 {
		return "was"
	}
	return "were"
}

func itThem(count int) string {
	if count == 1 {
		return "it"
	}
	return "them"
}

func pluralY(count int) string {
	if count == 1 {
		return "y"
	}
	return "ies"
}

func sortedSetKeys(set map[string]bool) []string {
	keys := make([]string, 0, len(set))
	for key := range set {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func plural(count int) string {
	if count == 1 {
		return ""
	}
	return "s"
}

func writeRiskText(out io.Writer, report riskReport) error {
	out = termsafe.NewWriter(out)
	fmt.Fprintf(out, "CHANGESET RISK: %s %s  (%d entities changed, %d analyzed)\n", riskLabel(report.OverallRisk), riskIcon(report.OverallRisk), report.EntitiesChanged, report.EntitiesAnalyzed)
	if report.NotAssessedReason != "" {
		fmt.Fprintf(out, "Not assessed: %s\n", report.NotAssessedReason)
	}
	if report.Checkpoint != "" {
		fmt.Fprintf(out, "Checkpoint: %s\n", report.Checkpoint)
	} else {
		fmt.Fprintf(out, "Base: %s  Head: %s\n", report.Base, report.Head)
	}
	if gate := report.Gate; gate != nil {
		fmt.Fprintf(out, "GATE: %s (%s)\n", gate.verdict(), gate.thresholds())
		for _, reason := range gate.Reasons {
			fmt.Fprintf(out, "  - %s\n", reason)
		}
		for _, note := range gate.Notes {
			fmt.Fprintf(out, "  Note: %s\n", note)
		}
	}
	writeRiskPartialFailures(out, report)
	if len(report.Entries) == 0 {
		fmt.Fprintln(out, "No semantic entity changes detected.")
	}
	for _, entry := range report.Entries {
		fmt.Fprintf(out, "\n%s %s  %s [%s]\n", riskIcon(entry.Level), riskLabel(entry.Level), entry.Name, entry.ChangeType)
		if entry.FilePath != "" {
			kind := entry.Kind
			if entry.Generated {
				kind += ", generated"
			}
			fmt.Fprintf(out, "  Evidence location: %s:%d (%s)\n", entry.FilePath, entry.StartLine, kind)
		}
		if entry.Level != riskNotAssessed {
			fmt.Fprintln(out, "  Graph evidence:")
			fmt.Fprintf(out, "    %d direct callers, %d transitive callers, %d type consumers, %d callees\n", entry.Evidence.DirectCallers, entry.Evidence.TransitiveCallers, entry.Evidence.TypeConsumers, entry.Evidence.Callees)
			for _, caller := range entry.Evidence.TopCallers {
				fmt.Fprintf(out, "    - %s:%d  %s\n", caller.FilePath, caller.StartLine, caller.Name)
			}
			if entry.Evidence.TestCallers > 0 {
				fmt.Fprintf(out, "  Test code that calls it (not counted as callers): %d\n", entry.Evidence.TestCallers)
				for _, caller := range entry.Evidence.TopTestCallers {
					fmt.Fprintf(out, "    - %s:%d  %s\n", caller.FilePath, caller.StartLine, caller.Name)
				}
			}
		}
		fmt.Fprintf(out, "  Our inference: %s\n", entry.Inference)
		for _, limitation := range entry.Limitations {
			fmt.Fprintf(out, "  Limitation: %s\n", limitation)
		}
	}
	fmt.Fprintf(out, "\nRECOMMENDED TESTS (%d files, from graph caller/co-change relationships)\n", len(report.RecommendedTests))
	for _, test := range report.RecommendedTests {
		fmt.Fprintf(out, "  %s\n", test)
	}
	if len(report.RecommendedTests) > 0 {
		fmt.Fprintln(out, "  Verify by running the relevant test files; recommendations are path-based, not coverage-based.")
	}
	listed, split := sem.SplitChangedNotAnalyzed(report.Warnings)
	if len(listed) > 0 {
		fmt.Fprintln(out, "\nCHANGED, NOT ANALYSED")
		for _, warning := range listed {
			fmt.Fprintf(out, "  %s: %s [%s]\n", warning.FilePath, sem.ChangedNotAnalyzedReason(warning), warning.Code)
		}
	}
	var warnings []sem.ProviderWarning
	for _, warning := range split {
		// Generated files are labelled on their entries instead.
		if warning.Code != sem.GeneratedFileCode {
			warnings = append(warnings, warning)
		}
	}
	if len(warnings) > 0 {
		fmt.Fprintln(out, "\nWARNINGS")
		for _, warning := range warnings {
			fmt.Fprintf(out, "  %s", warning.Code)
			if warning.FilePath != "" {
				fmt.Fprintf(out, " %s", warning.FilePath)
			}
			if warning.EffectOnCompleteness != "" {
				fmt.Fprintf(out, " (%s)", warning.EffectOnCompleteness)
			}
			if warning.Detail != "" {
				fmt.Fprintf(out, ": %s", warning.Detail)
			}
			fmt.Fprintln(out)
		}
	}
	for _, limitation := range report.Limitations {
		fmt.Fprintf(out, "Limitation: %s\n", limitation)
	}
	return nil
}

func writeRiskPartialFailures(out io.Writer, report riskReport) {
	if len(report.PartialFailures) == 0 {
		return
	}
	total := len(report.PartialFailures) + report.PartialFailuresOmitted
	switch report.PartialFailureScope {
	case "repository":
		fmt.Fprintf(out, "PARTIAL FAILURES (%d file%s the graph could not fully read; repository-wide: none can hold a caller or consumer of an assessed entity)\n", total, plural(total))
	default:
		fmt.Fprintf(out, "PARTIAL FAILURES (%d file%s the graph could not fully read)\n", total, plural(total))
	}
	// A file the diff read with the same failure is named, with its
	// diff-specific effect, under WARNINGS or CHANGED, NOT ANALYSED; do not
	// name it twice.
	named := map[[2]string]string{}
	for _, warning := range report.Warnings {
		section := "WARNINGS"
		if sem.IsChangedNotAnalyzed(warning) {
			section = "CHANGED, NOT ANALYSED"
		}
		named[[2]string{warning.Code, filepath.ToSlash(warning.FilePath)}] = section
	}
	underWarnings, underNotAnalyzed := 0, 0
	for _, failure := range report.PartialFailures {
		if section := named[[2]string{failure.Code, filepath.ToSlash(failure.FilePath)}]; failure.FilePath != "" && section != "" {
			if section == "WARNINGS" {
				underWarnings++
			} else {
				underNotAnalyzed++
			}
			continue
		}
		fmt.Fprintf(out, "  %s", failure.Code)
		if failure.FilePath != "" {
			fmt.Fprintf(out, " %s", failure.FilePath)
		}
		if failure.Detail != "" {
			fmt.Fprintf(out, ": %s", failure.Detail)
		} else if failure.EffectOnCompleteness != "" {
			fmt.Fprintf(out, ": %s", failure.EffectOnCompleteness)
		}
		fmt.Fprintln(out)
	}
	if underWarnings > 0 {
		fmt.Fprintf(out, "  %d more listed under WARNINGS\n", underWarnings)
	}
	if underNotAnalyzed > 0 {
		fmt.Fprintf(out, "  %d more listed under CHANGED, NOT ANALYSED\n", underNotAnalyzed)
	}
	if report.PartialFailuresOmitted > 0 {
		fmt.Fprintf(out, "  ... and %d more not listed\n", report.PartialFailuresOmitted)
	}
}

func riskLabel(level riskLevel) string {
	return strings.ToUpper(strings.ReplaceAll(string(level), "_", " "))
}

func riskIcon(level riskLevel) string {
	switch level {
	case riskHigh:
		return "🔴"
	case riskMedium:
		return "🟡"
	case riskNotAssessed:
		return "⚪"
	default:
		return "🟢"
	}
}
