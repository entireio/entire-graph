package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"maps"
	"path"
	"slices"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// `unused` lists the functions, methods and types nothing in the repository
// uses. A missing relation is not proof of that: static resolution misses
// calls, so relations alone would report used code. A definition is therefore
// reported as unused only when both hold:
//
//   - no recorded relation uses it, from outside itself; and
//   - its name is written nowhere else in the repository's text files
//     (unused_scan.go), leaving out comment lines and documentation.
//
// That is strong evidence and not proof: a method a library calls by a fixed
// name is written nowhere. The rules in unused_rules.go catch the common ones.
//
// Anything a definition could still be used through gets its own status, which
// the default answer counts and does not list.

const (
	defaultUnusedLimit = 100
	// unusedScanMaxFileBytes bounds one file of the name scan.
	unusedScanMaxFileBytes = 16 << 20
	// unusedScanMaxUnindexedBytes bounds the files outside the index together:
	// a small repository can name one large blob many times.
	unusedScanMaxUnindexedBytes = 1 << 30
	unusedScanWarningCode       = "W_UNUSED_SCAN_INCOMPLETE"
)

const (
	unusedStatusUnused    = "unused"
	unusedStatusTestOnly  = "test-only"
	unusedStatusExported  = "exported"
	unusedStatusMentioned = "mentioned"
	unusedStatusImplicit  = "implicit"
)

// unusedStatuses are the --status values, in answer order.
var unusedStatuses = []string{unusedStatusUnused, unusedStatusTestOnly, unusedStatusExported, unusedStatusMentioned, unusedStatusImplicit}

var unusedTitles = map[string]string{
	unusedStatusUnused:    "No use found: no recorded use, and the name is written nowhere else",
	unusedStatusTestOnly:  "Used only by tests",
	unusedStatusExported:  "Not used here, but code outside the repository can use it",
	unusedStatusMentioned: "No recorded use, but the name is written elsewhere",
	unusedStatusImplicit:  "No recorded use, but a framework, runtime or base type may call it",
}

// unusedLanguages are the languages whose visibility and calling conventions
// unusedVisibility and unusedImplicit know. Definitions in other languages are
// counted in not_checked, never judged.
var unusedLanguages = map[string]bool{
	"C": true, "C#": true, "Go": true, "Java": true, "JavaScript": true, "Python": true, "Rust": true, "TypeScript": true,
}

var unusedTypeKinds = map[string]bool{
	"class": true, "enum": true, "interface": true, "record": true, "struct": true, "trait": true, "type": true,
}

// unusedIgnoredRelations are the relation types that do not show a use of
// their target: structure, similarity and history, a value flowing back to a
// caller, and an override naming the method it replaces. A type this list does
// not name counts as a use, so a new relation can only shorten the answer.
var unusedIgnoredRelations = map[string]bool{
	"DEFINES": true, "CONTAINS": true, "SIMILAR_TO": true, "FILE_CHANGES_WITH": true, "DATA_FLOWS": true, "OVERRIDES": true,
}

type unusedFlags struct {
	graphLookupFlags
	Statuses []string
	In       sem.DirectoryScope
}

type unusedMention struct {
	FilePath string `json:"file_path"`
	Line     int    `json:"line"`
}

type unusedEntry struct {
	Status string           `json:"status"`
	Symbol neighborEndpoint `json:"symbol"`
	// Reason says why the status is not "unused".
	Reason string `json:"reason,omitempty"`
	// Mention is the first place the name is written without a relation.
	Mention *unusedMention `json:"mention,omitempty"`
}

type unusedResponse struct {
	Statuses []string `json:"statuses"`
	In       string   `json:"in,omitempty"`
	// Checked counts the definitions judged, used ones included.
	Checked int           `json:"checked"`
	Entries []unusedEntry `json:"entries"`
	Total   int           `json:"total"`
	// ByStatus counts every status, listed or not.
	ByStatus map[string]int `json:"by_status"`
	// NotChecked counts definitions per language the command does not judge.
	NotChecked      map[string]int        `json:"not_checked"`
	Truncated       bool                  `json:"truncated"`
	PartialFailures []sem.PartialFailure  `json:"partial_failures"`
	Warnings        []sem.ProviderWarning `json:"warnings,omitempty"`
	NextSteps       []nextStep            `json:"next_steps,omitempty"`
}

func parseUnusedFlags(args []string) (unusedFlags, error) {
	flags := unusedFlags{graphLookupFlags: newGraphLookupFlags(defaultUnusedLimit)}
	for index := 0; index < len(args); index++ {
		next, ok, err := flags.parseShared("unused", args, index)
		if err != nil {
			return flags, err
		}
		if ok {
			index = next
			continue
		}
		switch args[index] {
		case "--status":
			if index+1 >= len(args) {
				return flags, errors.New("--status requires a value")
			}
			index++
			for _, part := range strings.Split(args[index], ",") {
				part = strings.ToLower(strings.TrimSpace(part))
				if part == "" {
					continue
				}
				if part == "all" {
					flags.Statuses = append(flags.Statuses, unusedStatuses...)
					continue
				}
				if !slices.Contains(unusedStatuses, part) {
					return flags, fmt.Errorf("unused --status must be all or one of %s, got %q", strings.Join(unusedStatuses, ", "), part)
				}
				flags.Statuses = append(flags.Statuses, part)
			}
		case "--in":
			flags.In, index, err = directoryScopeFlag(args, index)
			if err != nil {
				return flags, err
			}
		default:
			return flags, fmt.Errorf("unused received unexpected argument %q", args[index])
		}
	}
	if len(flags.Statuses) == 0 && slices.Contains(args, "--status") {
		return flags, errors.New("--status requires a non-empty value")
	}
	if len(flags.Statuses) == 0 {
		flags.Statuses = []string{unusedStatusUnused}
	}
	// Answer order, once each, whatever order they were given in.
	flags.Statuses = slices.DeleteFunc(slices.Clone(unusedStatuses), func(status string) bool {
		return !slices.Contains(flags.Statuses, status)
	})
	if err := flags.validateFormat("unused"); err != nil {
		return flags, err
	}
	if flags.Profile != "full" {
		return flags, errors.New("unused requires --profile full, the only one that records every kind of use")
	}
	return flags, nil
}

func runUnused(ctx context.Context, opts Options, args []string) error {
	flags, err := parseUnusedFlags(args)
	if err != nil {
		return err
	}
	snapshot, ctx, err := loadGraphLookupSnapshot(ctx, opts, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	if err := flags.In.CheckFiles(snapshot.Files); err != nil {
		return err
	}
	candidates, response := unusedCandidates(snapshot, flags)
	scan := newUnusedScan(snapshot, candidates)
	if err := scan.run(ctx, snapshot, flags.Worktree); err != nil {
		return err
	}
	fillUnused(&response, snapshot, scan, flags)
	response.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), append(lookupWarnings(snapshot), scan.warnings()...), func() []string {
		var paths []string
		for _, entry := range response.Entries {
			paths = append(paths, entry.Symbol.FilePath)
		}
		return paths
	})
	if flags.Format == "json" {
		return writeLookupJSON(opts.Stdout, response)
	}
	return writeUnusedText(termsafe.NewWriter(opts.Stdout), response)
}

// unusedCandidates returns the definitions with no recorded use outside tests,
// and a response holding the counts known so far.
func unusedCandidates(snapshot sem.ProviderSnapshot, flags unusedFlags) ([]*unusedCandidate, unusedResponse) {
	response := unusedResponse{
		Statuses: flags.Statuses, In: string(flags.In), Entries: []unusedEntry{},
		ByStatus: map[string]int{}, NotChecked: map[string]int{},
		PartialFailures: append([]sem.PartialFailure{}, snapshot.Header.PartialFailures...),
	}
	symbols := make(map[string]sem.SymbolRecord, len(snapshot.Symbols))
	for _, symbol := range snapshot.Symbols {
		symbols[symbol.ID] = symbol
	}
	endpoints := graphEndpoints(snapshot)
	markTestScopedEndpoints(endpoints, snapshot.Relations)
	// Where a file did not parse cleanly, a definition can swallow the ones
	// after it, so what the graph places inside it may be outside.
	broken := brokenFiles(snapshot)
	inside := func(outer, id string) bool {
		return id == outer || !broken[symbols[outer].FilePath] && containsSymbol(symbols, outer, id)
	}
	used, testUsed := map[string]bool{}, map[string]bool{}
	for _, relation := range snapshot.Relations {
		if unusedIgnoredRelations[relation.Type] {
			continue
		}
		// A structural match (a Go method set) names no interface.
		if relation.Type == "IMPLEMENTS" && relation.Resolution == "type_inferred" {
			continue
		}
		if _, ok := symbols[relation.ToID]; !ok {
			continue
		}
		by := used
		if relation.Type == "TESTS" || endpointIsTest(endpointOrID(endpoints, relation.FromID)) {
			by = testUsed
		}
		// Using a member from outside its type uses the type too: a C#
		// extension method is called without naming its class.
		for id, depth := relation.ToID, 0; id != "" && depth < 32 && !inside(id, relation.FromID); depth++ {
			by[id] = true
			id = symbols[id].ContainerID
		}
	}
	// What execution enters through is used, by whatever starts it, and so
	// is the type that holds it.
	entries := buildEntryPoints(snapshot, entryPointFlags{graphLookupFlags: graphLookupFlags{Limit: int(^uint(0) >> 1)}, Kinds: entryPointKinds})
	starts := make([]string, 0, len(entries.EntryPoints))
	for _, entry := range entries.EntryPoints {
		starts = append(starts, entry.Handler.ID)
	}
	for _, symbol := range snapshot.Symbols {
		if symbol.Language == "C#" && symbol.Name == "Main" && symbol.Kind == "method" {
			starts = append(starts, symbol.ID)
		}
	}
	for _, id := range starts {
		for depth := 0; id != "" && depth < 32; depth++ {
			used[id] = true
			id = symbols[id].ContainerID
		}
	}
	var candidates []*unusedCandidate
	for _, symbol := range snapshot.Symbols {
		callable := symbol.Kind == "function" || symbol.Kind == "method"
		if !callable && !unusedTypeKinds[symbol.Kind] || symbol.Recovered || !flags.In.Contains(symbol.FilePath) {
			continue
		}
		if endpointIsTest(endpoints[symbol.ID]) {
			continue
		}
		if !unusedLanguages[symbol.Language] {
			response.NotChecked[symbol.Language]++
			continue
		}
		container, contained := symbols[symbol.ContainerID]
		if unusedAlwaysRuns(symbol, container) ||
			callable && contained && (container.Kind == "interface" || container.Kind == "trait") ||
			symbol.Language == "C" && (symbol.Kind == "enum" || symbol.Kind == "struct") {
			continue
		}
		response.Checked++
		if used[symbol.ID] {
			continue
		}
		candidate := &unusedCandidate{symbol: symbol, endpoint: endpoints[symbol.ID], callable: callable, testUsed: testUsed[symbol.ID], broken: broken[symbol.FilePath]}
		for id := symbol.ContainerID; id != "" && len(candidate.containers) < 32; id = symbols[id].ContainerID {
			if _, ok := symbols[id]; !ok {
				break
			}
			candidate.containers = append(candidate.containers, symbols[id])
		}
		candidates = append(candidates, candidate)
	}
	return candidates, response
}

// Resolve bases only after scanning all files. A base can be declared in
// another file, outside --in or after its subclass in scan order.
func (scan *unusedScan) classify(snapshot sem.ProviderSnapshot) {
	symbols := make(map[string]sem.SymbolRecord, len(snapshot.Symbols))
	for _, symbol := range snapshot.Symbols {
		symbols[symbol.ID] = symbol
	}
	external := scan.externalBases(snapshot, func(base string) bool { return !unusedPlainBases[base] })
	registering := scan.registeringBases(snapshot, symbols)
	for _, candidate := range scan.candidates {
		if candidate.decl == nil {
			continue
		}
		if !candidate.callable {
			candidate.externalBase = registering[candidate.symbol.ID]
		} else {
			candidate.externalBase = external[candidate.symbol.ContainerID]
		}
		candidate.implicit = candidate.implicitUse()
	}
}

// containsSymbol reports whether id is outer or defined inside it.
func containsSymbol(symbols map[string]sem.SymbolRecord, outer, id string) bool {
	for range 32 {
		if id == outer {
			return true
		}
		symbol, ok := symbols[id]
		if !ok || symbol.ContainerID == "" {
			return false
		}
		id = symbol.ContainerID
	}
	return false
}

// externalBases maps a type to the name of a base outside the repository that
// it extends or implements, directly or through a base in the repository, when
// counts accepts the base's last name.
func (scan *unusedScan) externalBases(snapshot sem.ProviderSnapshot, counts func(base string) bool) map[string]string {
	names := map[string]string{}
	for _, external := range snapshot.Externals {
		names[external.ID] = external.Value
	}
	external, parents := map[string]string{}, map[string][]string{}
	last := func(name string) string { return name[strings.LastIndexAny(name, ".:")+1:] }
	for _, relation := range snapshot.Relations {
		switch relation.Type {
		case "EXTENDS", "INHERITS", "IMPLEMENTS":
			name, ok := names[relation.ToID]
			switch {
			case !ok:
				parents[relation.FromID] = append(parents[relation.FromID], relation.ToID)
			case counts(last(name)) && external[relation.FromID] == "":
				external[relation.FromID] = name
			}
		}
	}
	// The graph records no relation for a base it cannot resolve, such as
	// models.Model, so the declaration is read as well.
	for _, symbol := range snapshot.Symbols {
		if !unusedTypeKinds[symbol.Kind] || external[symbol.ID] != "" {
			continue
		}
		d := scan.declarations[symbol.ID]
		if d == nil {
			continue
		}
		for _, base := range d.Bases {
			if counts(last(base)) && (len(parents[symbol.ID]) == 0 || strings.Contains(base, ".")) {
				external[symbol.ID] = base
				break
			}
		}
	}
	// Carry the external base down the in-repository hierarchy, one level at
	// a time. The smallest name wins, so the answer has one spelling.
	children := map[string][]string{}
	for child, bases := range parents {
		for _, base := range bases {
			children[base] = append(children[base], child)
		}
	}
	level := maps.Clone(external)
	for len(level) > 0 {
		next := map[string]string{}
		for base, name := range level {
			for _, child := range children[base] {
				if external[child] == "" && (next[child] == "" || name < next[child]) {
					next[child] = name
				}
			}
		}
		maps.Copy(external, next)
		level = next
	}
	return external
}

// registeringBases maps a type to a base, in the repository or outside it,
// that may find the type without naming it: a plugin registry, a test runner,
// a container scanning for implementations.
func (scan *unusedScan) registeringBases(snapshot sem.ProviderSnapshot, symbols map[string]sem.SymbolRecord) map[string]string {
	names := scan.externalBases(snapshot, registeringBase)
	// A class with __init_subclass__ is told of every class below it.
	var told []string
	for _, symbol := range snapshot.Symbols {
		if symbol.Name == "__init_subclass__" && symbol.ContainerID != "" {
			told = append(told, symbol.ContainerID)
		}
	}
	children := map[string][]string{}
	for _, relation := range snapshot.Relations {
		switch relation.Type {
		case "EXTENDS", "INHERITS", "IMPLEMENTS":
			base, ok := symbols[relation.ToID]
			if !ok {
				continue
			}
			children[base.ID] = append(children[base.ID], relation.FromID)
			if names[relation.FromID] == "" && registeringBase(base.Name) {
				names[relation.FromID] = base.Name
			}
		}
	}
	seen := map[string]bool{}
	for len(told) > 0 {
		base := told[0]
		told = told[1:]
		if seen[base] {
			continue
		}
		seen[base] = true
		for _, child := range children[base] {
			if names[child] == "" {
				names[child] = symbols[base].Name
			}
			told = append(told, child)
		}
	}
	return names
}

// brokenFiles are the files the parser did not read cleanly.
func brokenFiles(snapshot sem.ProviderSnapshot) map[string]bool {
	broken := map[string]bool{}
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.FilePath != "" {
			broken[failure.FilePath] = true
		}
	}
	return broken
}

// fillUnused gives every scanned candidate its status and lists the asked ones.
func fillUnused(response *unusedResponse, snapshot sem.ProviderSnapshot, scan *unusedScan, flags unusedFlags) {
	// What can happen to a member can keep its type: a decorator registers it
	// when the type is loaded, and a C# extension method is called without its
	// class being named.
	keeps := map[string]*unusedCandidate{}
	strength := func(member *unusedCandidate) int {
		switch {
		case member.implicit != "":
			return 3
		case member.mention != nil:
			return 2
		case member.unlisted || member.dynamic != "":
			return 1
		}
		return 0
	}
	for _, candidate := range scan.candidates {
		if !candidate.callable || len(candidate.containers) == 0 {
			continue
		}
		container := scan.declarations[candidate.containers[0].ID]
		extension := candidate.symbol.Language == "C#" && container != nil && container.Static
		if candidate.annotated || extension && (strength(candidate) > 0 || candidate.testMention || candidate.testUsed) {
			for _, container := range candidate.containers {
				if held := keeps[container.ID]; held == nil || strength(candidate) > strength(held) {
					keeps[container.ID] = candidate
				}
			}
		}
	}
	unused := map[string]bool{}
	var entries []unusedEntry
	for _, candidate := range scan.candidates {
		// Interface methods are contracts even when the method itself
		// has no standalone declaration in the syntax view.
		owner := scan.declarations[candidate.symbol.ContainerID]
		if candidate.callable && owner != nil && owner.Interface {
			response.Checked--
			continue
		}
		if candidate.decl == nil {
			// Without a matching parsed declaration we cannot judge its use.
			response.Checked--
			response.NotChecked[candidate.symbol.Language]++
			continue
		}
		// A Java enum constant and a C enum alias are used through their values.
		if candidate.decl.Test || candidate.decl.EnumConstant || candidate.decl.EnumAlias {
			response.Checked--
			continue
		}
		entry := unusedEntry{Symbol: candidate.endpoint}
		kept := keeps[candidate.symbol.ID]
		switch {
		case candidate.implicit != "":
			entry.Status, entry.Reason = unusedStatusImplicit, candidate.implicit
		case candidate.mention != nil:
			entry.Status, entry.Mention = unusedStatusMentioned, candidate.mention
		case kept != nil && kept.implicit != "":
			entry.Status, entry.Reason = unusedStatusImplicit, fmt.Sprintf("holds %s, %s", kept.symbol.Name, kept.implicit)
		case kept != nil && strength(kept) > 0:
			entry.Status, entry.Reason, entry.Mention = unusedStatusMentioned, "a member's name is written elsewhere", kept.mention
		case candidate.unlisted:
			entry.Status, entry.Reason = unusedStatusMentioned, "named in a file outside the index"
		case candidate.dynamic != "":
			entry.Status, entry.Reason = unusedStatusMentioned, fmt.Sprintf("%q is written elsewhere, so the name may be built at run time", candidate.dynamic)
		case scan.exported(candidate):
			entry.Status = unusedStatusExported
		case candidate.testUsed || candidate.testMention || kept != nil:
			entry.Status = unusedStatusTestOnly
		default:
			entry.Status = unusedStatusUnused
			unused[candidate.symbol.ID] = true
		}
		entries = append(entries, entry)
	}
	containers := map[string]string{}
	for _, symbol := range snapshot.Symbols {
		containers[symbol.ID] = symbol.ContainerID
	}
	// Everything inside an unused definition goes with it.
	entries = slices.DeleteFunc(entries, func(entry unusedEntry) bool {
		id := containers[entry.Symbol.ID]
		for range 32 {
			if id == "" || unused[id] {
				break
			}
			id = containers[id]
		}
		return id != "" && unused[id]
	})
	order := func(status string) int { return slices.Index(unusedStatuses, status) }
	sort.SliceStable(entries, func(left, right int) bool {
		a, b := entries[left], entries[right]
		if a.Status != b.Status {
			return order(a.Status) < order(b.Status)
		}
		if a.Symbol.FilePath != b.Symbol.FilePath {
			return a.Symbol.FilePath < b.Symbol.FilePath
		}
		if a.Symbol.StartLine != b.Symbol.StartLine {
			return a.Symbol.StartLine < b.Symbol.StartLine
		}
		return a.Symbol.ID < b.Symbol.ID
	})
	for _, status := range unusedStatuses {
		response.ByStatus[status] = 0
	}
	for _, entry := range entries {
		response.ByStatus[entry.Status]++
		if !slices.Contains(flags.Statuses, entry.Status) {
			continue
		}
		response.Total++
		if len(response.Entries) < flags.Limit {
			response.Entries = append(response.Entries, entry)
		}
	}
	response.Truncated = response.Total > len(response.Entries)
	if len(response.Entries) > 0 {
		response.NextSteps = []nextStep{suggest("check the first definition before removing it", "impact", response.Entries[0].Symbol, flags.view())}
	}
}

func writeUnusedText(out io.Writer, response unusedResponse) error {
	var err error
	write := func(format string, args ...any) {
		if err == nil {
			_, err = fmt.Fprintf(out, format, args...)
		}
	}
	if response.Total == 0 {
		write("None of the %d definitions checked is %s.\n", response.Checked, strings.Join(response.Statuses, " or "))
	}
	current := ""
	for _, entry := range response.Entries {
		if entry.Status != current {
			current = entry.Status
			write("%s (%d):\n", unusedTitles[current], response.ByStatus[current])
		}
		detail := entry.Reason
		if entry.Mention != nil {
			see := fmt.Sprintf("see %s:%d", entry.Mention.FilePath, entry.Mention.Line)
			if detail != "" {
				see = detail + ", " + see
			}
			detail = see
		}
		if detail != "" {
			detail = " - " + detail
		}
		// A path can hold a line break, and a line of its own could pass for
		// this command's output.
		write("%s\n", termsafe.Line(fmt.Sprintf("- %s %s (%s)%s", entry.Symbol.Kind, endpointDisplayName(entry.Symbol), endpointFileLine(entry.Symbol), detail)))
	}
	if response.Truncated {
		write("- ... %d more (raise --limit)\n", response.Total-len(response.Entries))
	}
	var others []string
	for _, status := range unusedStatuses {
		if count := response.ByStatus[status]; count > 0 && !slices.Contains(response.Statuses, status) {
			others = append(others, fmt.Sprintf("%d %s", count, status))
		}
	}
	if len(others) > 0 {
		write("\nAlso without a recorded use, not listed: %s. List them with --status.\n", strings.Join(others, ", "))
	}
	if len(response.NotChecked) > 0 {
		languages := make([]string, 0, len(response.NotChecked))
		for language := range response.NotChecked {
			languages = append(languages, language)
		}
		sort.Strings(languages)
		for index, language := range languages {
			languages[index] = fmt.Sprintf("%d %s", response.NotChecked[language], language)
		}
		write("Not checked: %s definitions.\n", strings.Join(languages, ", "))
	}
	if err == nil {
		appendLookupWarnings(out, response.Warnings)
		for _, warning := range response.Warnings {
			if warning.Code == unusedScanWarningCode {
				write("  %s\n", termsafe.Line(warning.Detail))
			}
		}
	}
	return err
}

// ancestorDirs lists the directory of name and each one above it, "" last.
func ancestorDirs(name string) []string {
	var dirs []string
	for dir := path.Dir(name); ; dir = path.Dir(dir) {
		if dir == "." || dir == "/" {
			return append(dirs, "")
		}
		dirs = append(dirs, dir)
	}
}
