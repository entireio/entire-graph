package cli

import (
	"context"
	"fmt"
	"io"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// `unresolved` lists the calls the graph did not resolve to exactly one local
// definition, with the reason each relation records:
//
//   - external: the call ends at an external endpoint (an imported library
//     symbol, or a name no local definition matched);
//   - heuristic: the call reaches a local definition through a resolution the
//     provenance contract reads as AMBIGUOUS (name_only, signature, shallow,
//     file, ...; sem.EdgeProvenance), so another definition may be the real one;
//   - ambiguous: one call site has relations to more than one target.
//
// A call whose target the graph could not determine at all leaves no record,
// so it cannot be listed here; every answer says so.

const defaultUnresolvedLimit = 50

// unresolvedNotRecordedNote is the coverage limit every answer carries.
const unresolvedNotRecordedNote = "calls the graph could not attach to any target leave no relation, so they are not listed; read the caller's source for those"

type unresolvedFlags struct {
	graphLookupFlags
	Symbol string
	File   string
}

type unresolvedCall struct {
	Status     string           `json:"status"`
	Caller     neighborEndpoint `json:"caller"`
	Target     neighborEndpoint `json:"target"`
	Relation   string           `json:"relation"`
	Confidence float64          `json:"confidence"`
	Resolution string           `json:"resolution,omitempty"`
	Provenance string           `json:"provenance"`
	Reason     string           `json:"reason,omitempty"`
	// CallText is the call as written, when the relation's evidence keeps it.
	CallText string `json:"call_text,omitempty"`
	// Line is the call's line in the caller, recovered from source the way
	// neighbors recovers it; 0 when it could not be found.
	Line int `json:"line,omitempty"`
	// Candidates are the other targets an ambiguous call site reaches.
	Candidates []neighborEndpoint `json:"candidates,omitempty"`

	site *sem.RelationRecord
}

type unresolvedResponse struct {
	Symbol string `json:"symbol,omitempty"`
	File   string `json:"file,omitempty"`
	// Callers are the definitions the scope selected; empty for the whole
	// repository.
	Callers   []neighborEndpoint `json:"callers,omitempty"`
	Calls     []unresolvedCall   `json:"calls"`
	Total     int                `json:"total"`
	Truncated bool               `json:"truncated"`
	// ByStatus and ByResolution count every listed call, before --limit.
	ByStatus        map[string]int        `json:"by_status"`
	ByResolution    map[string]int        `json:"by_resolution"`
	ResolvedCalls   int                   `json:"resolved_calls"`
	Note            string                `json:"note"`
	PartialFailures []sem.PartialFailure  `json:"partial_failures"`
	Warnings        []sem.ProviderWarning `json:"warnings,omitempty"`
	NextSteps       []nextStep            `json:"next_steps,omitempty"`
}

func parseUnresolvedFlags(args []string) (unresolvedFlags, error) {
	flags := unresolvedFlags{graphLookupFlags: newGraphLookupFlags(defaultUnresolvedLimit)}
	for index := 0; index < len(args); index++ {
		next, ok, err := flags.parseShared(args, index)
		if err != nil {
			return flags, err
		}
		if ok {
			index = next
			continue
		}
		switch args[index] {
		case "--symbol", "--file":
			if index+1 >= len(args) {
				return flags, fmt.Errorf("%s requires a value", args[index])
			}
			if args[index] == "--symbol" {
				flags.Symbol = args[index+1]
			} else {
				flags.File = args[index+1]
			}
			index++
		default:
			return flags, fmt.Errorf("unresolved received unexpected argument %q", args[index])
		}
	}
	return flags, flags.validateFormat("unresolved")
}

func runUnresolved(ctx context.Context, opts Options, args []string) error {
	flags, err := parseUnresolvedFlags(args)
	if err != nil {
		return err
	}
	snapshot, _, err := loadGraphLookupSnapshot(ctx, opts, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	readSource, closeSource := openSnapshotLineReaderOrDegrade(ctx, snapshot, snapshotUsesWorktree(snapshot), opts.Stderr, nil)
	if closeSource != nil {
		defer closeSource()
	}
	response, scoped := buildUnresolvedResponse(snapshot, flags, readSource)
	if scoped {
		response.NextSteps = unresolvedNextSteps(response, flags)
	}
	if flags.Format == "json" {
		err = writeLookupJSON(opts.Stdout, response)
	} else {
		err = writeUnresolvedText(termsafe.NewWriter(opts.Stdout), response)
	}
	if err != nil {
		return err
	}
	if !scoped {
		if flags.Symbol != "" {
			return noMatchError("unresolved", "no symbol named %q", flags.Symbol)
		}
		return noMatchError("unresolved", "no indexed file %q", flags.File)
	}
	return nil
}

// unresolvedCallRelation reports whether a relation is a call.
func unresolvedCallRelation(relationType string) bool {
	switch relationType {
	case "CALLS", "CONSTRUCTS", "ASYNC_CALLS":
		return true
	}
	return false
}

// buildUnresolvedResponse returns the answer and whether the --symbol/--file
// scope selected anything (true without a scope).
func buildUnresolvedResponse(snapshot sem.ProviderSnapshot, flags unresolvedFlags, read lineReader) (unresolvedResponse, bool) {
	response := unresolvedResponse{
		Symbol: flags.Symbol, File: flags.File, Calls: []unresolvedCall{},
		ByStatus: map[string]int{}, ByResolution: map[string]int{},
		Note:            unresolvedNotRecordedNote,
		PartialFailures: []sem.PartialFailure{},
	}
	endpoints := graphEndpoints(snapshot)
	var inScope func(id string) bool
	if flags.Symbol != "" || flags.File != "" {
		var file string
		if flags.File != "" {
			record, ok := fileCardFile(snapshot, flags.File)
			if !ok {
				return response, false
			}
			file = record.Path
			response.File = file
		}
		callers := map[string]bool{}
		if flags.Symbol != "" {
			ref := parseSymbolRef(flags.Symbol, file, 0, "", snapshot.Header.RepoRoot, snapshotFilePaths(snapshot))
			for _, symbol := range resolveFocusSymbols(snapshot.Symbols, ref) {
				callers[symbol.ID] = true
				response.Callers = append(response.Callers, endpointForSymbol(symbol))
			}
			if len(callers) == 0 {
				return response, false
			}
			sortEndpoints(response.Callers)
		} else {
			for _, symbol := range snapshot.Symbols {
				if symbol.FilePath == file {
					callers[symbol.ID] = true
				}
			}
		}
		inScope = func(id string) bool { return callers[id] }
		scopedFiles := map[string]bool{}
		for _, caller := range response.Callers {
			scopedFiles[caller.FilePath] = true
		}
		if file != "" {
			scopedFiles[file] = true
		}
		for _, failure := range snapshot.Header.PartialFailures {
			if scopedFiles[failure.FilePath] {
				response.PartialFailures = append(response.PartialFailures, failure)
			}
		}
	} else {
		inScope = func(string) bool { return true }
		response.PartialFailures = append(response.PartialFailures, snapshot.Header.PartialFailures...)
	}

	// Group call relations by call site, so one site with several targets
	// is reported once, as ambiguous.
	type siteKey struct {
		from string
		span int
		text string
	}
	sites := map[siteKey][]*sem.RelationRecord{}
	var order []siteKey
	for index := range snapshot.Relations {
		relation := &snapshot.Relations[index]
		if !unresolvedCallRelation(relation.Type) || !inScope(relation.FromID) {
			continue
		}
		key := siteKey{from: relation.FromID}
		if len(relation.Evidence) == 1 && relation.Evidence[0].StartLine > 0 && relation.Evidence[0].Detail != "" {
			key.span, key.text = relation.Evidence[0].StartLine, relation.Evidence[0].Detail
		} else {
			// Without one exact call site the relation is its own site.
			key.text = "\x00" + relation.ToID + "\x00" + relation.Type
		}
		if _, ok := sites[key]; !ok {
			order = append(order, key)
		}
		sites[key] = append(sites[key], relation)
	}
	var calls []unresolvedCall
	for _, key := range order {
		relations := sites[key]
		targets := map[string]bool{}
		for _, relation := range relations {
			targets[relation.ToID] = true
		}
		caller := endpointOrID(endpoints, key.from)
		if len(targets) > 1 {
			sort.SliceStable(relations, func(left, right int) bool { return relations[left].ToID < relations[right].ToID })
			first := relations[0]
			call := unresolvedCall{
				Status: "ambiguous", Caller: caller, Target: endpointOrID(endpoints, first.ToID),
				Relation: first.Type, Confidence: first.Confidence, Resolution: first.Resolution,
				Provenance: sem.EdgeProvenance(first.Type, first.Resolution),
				Reason:     fmt.Sprintf("one call site has relations to %d targets", len(targets)),
				CallText:   relationDetail(*first),
				site:       first,
			}
			seen := map[string]bool{first.ToID: true}
			for _, relation := range relations[1:] {
				if !seen[relation.ToID] {
					seen[relation.ToID] = true
					call.Candidates = append(call.Candidates, endpointOrID(endpoints, relation.ToID))
				}
			}
			calls = append(calls, call)
			continue
		}
		for _, relation := range relations {
			target := endpointOrID(endpoints, relation.ToID)
			status := ""
			switch {
			case target.External:
				status = "external"
			case sem.EdgeProvenance(relation.Type, relation.Resolution) == sem.ProvenanceAmbiguous:
				status = "heuristic"
			}
			if status == "" {
				response.ResolvedCalls++
				continue
			}
			calls = append(calls, unresolvedCall{
				Status: status, Caller: caller, Target: target, Relation: relation.Type,
				Confidence: relation.Confidence, Resolution: relation.Resolution, Reason: relation.Reason,
				Provenance: sem.EdgeProvenance(relation.Type, relation.Resolution),
				CallText:   relationDetail(*relation),
				site:       relation,
			})
		}
	}
	sort.SliceStable(calls, func(left, right int) bool {
		a, b := calls[left], calls[right]
		if a.Caller.FilePath != b.Caller.FilePath {
			return a.Caller.FilePath < b.Caller.FilePath
		}
		if a.Caller.StartLine != b.Caller.StartLine {
			return a.Caller.StartLine < b.Caller.StartLine
		}
		if a.CallText != b.CallText {
			return a.CallText < b.CallText
		}
		return endpointDisplayName(a.Target) < endpointDisplayName(b.Target)
	})
	for _, call := range calls {
		response.ByStatus[call.Status]++
		resolution := call.Resolution
		if resolution == "" {
			resolution = "unspecified"
		}
		response.ByResolution[resolution]++
	}
	response.Total = len(calls)
	if len(calls) > flags.Limit {
		calls = calls[:flags.Limit]
		response.Truncated = true
	}
	// Source is read only for the calls listed, so --limit bounds the reads.
	for index := range calls {
		calls[index].Line = relationCallLine(read, *calls[index].site)
	}
	response.Calls = calls
	return response, true
}

func unresolvedNextSteps(response unresolvedResponse, flags unresolvedFlags) []nextStep {
	repoArgs := lookupRepoArgs(flags.Repo, flags.Worktree)
	var steps []nextStep
	for _, call := range response.Calls {
		if call.Status == "heuristic" || call.Status == "ambiguous" {
			steps = append(steps, newNextStep("check which definition the first uncertain call reaches",
				append([]string{"def", symbolSelectorArg(call.Target)}, repoArgs...)...))
			break
		}
	}
	if len(response.Callers) == 1 {
		steps = append(steps, newNextStep("blast radius of the caller",
			append([]string{"impact", "--symbol", symbolSelectorArg(response.Callers[0])}, repoArgs...)...))
	}
	return steps
}

func writeUnresolvedText(out io.Writer, response unresolvedResponse) error {
	var err error
	write := func(format string, args ...any) {
		if err == nil {
			_, err = fmt.Fprintf(out, format, args...)
		}
	}
	scope := "the repository"
	switch {
	case response.Symbol != "" && len(response.Callers) == 0:
		write("No symbol named %s.\n", response.Symbol)
		return err
	case response.Symbol != "":
		scope = response.Symbol
	case response.File != "":
		scope = response.File
	}
	write("Unresolved calls in %s: %d", scope, response.Total)
	if response.Total > 0 {
		var parts []string
		for _, status := range []string{"external", "heuristic", "ambiguous"} {
			if count := response.ByStatus[status]; count > 0 {
				parts = append(parts, fmt.Sprintf("%d %s", count, status))
			}
		}
		write(" (%s)", strings.Join(parts, ", "))
	}
	write("; %d resolved\n", response.ResolvedCalls)
	for _, call := range response.Calls {
		site := endpointFileLine(call.Caller)
		if call.Line > 0 && call.Caller.FilePath != "" {
			site = fmt.Sprintf("%s:%d", call.Caller.FilePath, call.Line)
		}
		text := ""
		if call.CallText != "" {
			text = fmt.Sprintf(" `%s`", call.CallText)
		}
		write("- %s %s -> %s%s [%s %s %.2f] %s\n", call.Status, endpointDisplayName(call.Caller), endpointDisplayName(call.Target), text,
			call.Relation, call.Resolution, call.Confidence, site)
		if call.Reason != "" {
			write("    %s\n", call.Reason)
		}
		for _, candidate := range call.Candidates {
			write("    also -> %s (%s)\n", endpointDisplayName(candidate), endpointFileLine(candidate))
		}
	}
	if response.Truncated {
		write("- ... %d more (raise --limit)\n", response.Total-len(response.Calls))
	}
	write("Not listed: %s.\n", response.Note)
	if err == nil {
		appendLookupWarnings(out, response.Warnings)
	}
	return err
}
