package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"slices"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// `path` answers "how are these two symbols connected": the shortest chain of
// recorded relations from one to the other, breadth first, with each hop's
// relation, confidence and source line. Only relations the graph recorded are
// walked, so a missing path is not proof that none exists at run time.

const defaultPathMaxDepth = 8

// pathDefaultRelations is the call family neighbors and impact follow.
var pathDefaultRelations = []string{"CALLS", "CONSTRUCTS", "ASYNC_CALLS"}

type pathFlags struct {
	graphLookupFlags
	From       string
	To         string
	Relations  []string
	MaxDepth   int
	Undirected bool
}

type pathStep struct {
	From       neighborEndpoint `json:"from"`
	Relation   string           `json:"relation"`
	To         neighborEndpoint `json:"to"`
	Confidence float64          `json:"confidence"`
	Resolution string           `json:"resolution,omitempty"`
	// Detail is the relation as written (the call text for a call), when its
	// evidence keeps it.
	Detail string `json:"detail,omitempty"`
	// Line is a call's line in its caller, recovered from source the way
	// neighbors recovers it; 0 for other relations or when not found.
	Line int `json:"line,omitempty"`
	// Against reports an undirected walk that crossed this relation from its
	// target to its source: To holds the relation's source.
	Against bool `json:"against,omitempty"`
}

type pathResponse struct {
	From               string             `json:"from"`
	To                 string             `json:"to"`
	FromMatches        []neighborEndpoint `json:"from_matches"`
	ToMatches          []neighborEndpoint `json:"to_matches"`
	fromAside, toAside fieldsLeftAside
	Relations          []string `json:"relations"`
	MaxDepth           int      `json:"max_depth"`
	Found              bool     `json:"found"`
	// Direction is "forward" for a path from --from to --to, "reverse" when
	// only --to reaches --from (the steps then run from --to), and
	// "undirected" under --undirected.
	Direction string `json:"direction,omitempty"`
	Hops      int    `json:"hops"`
	// ViaExternal marks an undirected path through an external endpoint.
	ViaExternal bool `json:"via_external,omitempty"`
	// Start is the definition the path starts from: one of FromMatches, or of
	// ToMatches for a reverse path.
	Start *neighborEndpoint `json:"start,omitempty"`
	Steps []pathStep        `json:"steps"`
	Note  string            `json:"note,omitempty"`
	// DependencyEnd reports that an end is a manifest dependency record, which
	// only files reach (Note says how to find them).
	DependencyEnd   bool                    `json:"dependency_end,omitempty"`
	PartialFailures []sem.PartialFailure    `json:"partial_failures"`
	Warnings        []sem.ProviderWarning   `json:"warnings,omitempty"`
	Completeness    *sem.CompletenessReport `json:"completeness,omitempty"`
	NextSteps       []nextStep              `json:"next_steps,omitempty"`
}

// writeJSON gives the fields omitted at each end distinct JSON names.
// Text and JSON both read the selection made by buildPathResponse.
func (r pathResponse) writeJSON(out io.Writer) error {
	return writeLookupJSON(out, struct {
		pathResponse
		FromOtherFields      []neighborEndpoint `json:"from_other_fields,omitempty"`
		FromOtherFieldsTotal int                `json:"from_other_fields_total,omitempty"`
		ToOtherFields        []neighborEndpoint `json:"to_other_fields,omitempty"`
		ToOtherFieldsTotal   int                `json:"to_other_fields_total,omitempty"`
	}{
		pathResponse:         r,
		FromOtherFields:      r.fromAside.OtherFields,
		FromOtherFieldsTotal: r.fromAside.OtherFieldsTotal,
		ToOtherFields:        r.toAside.OtherFields,
		ToOtherFieldsTotal:   r.toAside.OtherFieldsTotal,
	})
}

func parsePathFlags(args []string) (pathFlags, error) {
	flags := pathFlags{graphLookupFlags: newGraphLookupFlags(1), MaxDepth: defaultPathMaxDepth}
	for index := 0; index < len(args); index++ {
		if args[index] == "--limit" {
			// A path is one chain; there is no list to limit.
			return flags, errors.New("path does not take --limit; bound the search with --max-depth")
		}
		next, ok, err := flags.parseShared("path", args, index)
		if err != nil {
			return flags, err
		}
		if ok {
			index = next
			continue
		}
		value := func() (string, error) {
			if index+1 >= len(args) {
				return "", fmt.Errorf("%s requires a value", args[index])
			}
			index++
			return args[index], nil
		}
		switch args[index] {
		case "--from":
			if flags.From, err = value(); err != nil {
				return flags, err
			}
		case "--to":
			if flags.To, err = value(); err != nil {
				return flags, err
			}
		case "--relation":
			item, err := value()
			if err != nil {
				return flags, err
			}
			if flags.Relations, err = appendRelationFilter(flags.Relations, item); err != nil {
				return flags, err
			}
		case "--max-depth":
			if flags.MaxDepth, index, err = searchPositiveIntFlag(args, index); err != nil {
				return flags, err
			}
		case "--undirected":
			flags.Undirected = true
		default:
			return flags, fmt.Errorf("path received unexpected argument %q", args[index])
		}
	}
	if strings.TrimSpace(flags.From) == "" || strings.TrimSpace(flags.To) == "" {
		return flags, errors.New("path requires --from and --to")
	}
	if len(flags.Relations) == 0 {
		flags.Relations = append([]string(nil), pathDefaultRelations...)
	}
	return flags, flags.validateFormat("path")
}

func runPath(ctx context.Context, opts Options, args []string) error {
	flags, err := parsePathFlags(args)
	if err != nil {
		return err
	}
	// The line reader below must use the same child commits as the graph.
	ctx, repo, err := flags.resolveCheckout(ctx, opts.Env, flags.Repo)
	if err != nil {
		return err
	}
	snapshot, _, err := loadRepoLookupSnapshot(ctx, opts, repo, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	readSource, closeSource := openSnapshotLineReaderOrDegrade(ctx, snapshot, snapshotUsesWorktree(snapshot), opts.Stderr, nil)
	if closeSource != nil {
		defer closeSource()
	}
	response := buildPathResponse(snapshot, flags, readSource)
	response.NextSteps = pathNextSteps(response, flags)
	response.Completeness = walkCompleteness(snapshot)
	response.Warnings = lookupWarnings(snapshot)
	if response.Found {
		response.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), response.Warnings, func() []string {
			var paths []string
			for _, step := range response.Steps {
				paths = append(paths, step.From.FilePath, step.To.FilePath)
			}
			return paths
		})
	}
	if flags.Format == "json" {
		err = response.writeJSON(opts.Stdout)
	} else {
		err = writePathText(termsafe.NewWriter(opts.Stdout), response)
	}
	if err != nil {
		return err
	}
	switch {
	case len(response.FromMatches) == 0:
		return noMatchError("path", "no symbol named %q", flags.From)
	case len(response.ToMatches) == 0:
		return noMatchError("path", "no symbol named %q", flags.To)
	case !response.Found:
		return noMatchError("path", "no recorded path from %q to %q within %d hops", flags.From, flags.To, flags.MaxDepth)
	}
	return nil
}

func pathNextSteps(response pathResponse, flags pathFlags) []nextStep {
	view := flags.view()
	switch {
	case len(response.FromMatches) == 0 || len(response.ToMatches) == 0:
		return nil
	case !response.Found && response.DependencyEnd:
		for _, end := range append(append([]neighborEndpoint{}, response.ToMatches...), response.FromMatches...) {
			if end.Kind == "dependency" {
				return []nextStep{suggest("the files that import the package", "impact", end, view)}
			}
		}
		return nil
	case !response.Found && !flags.Undirected:
		return []nextStep{newNextStep("look for a connection in either direction",
			append([]string{"path", "--from", flags.From, "--to", flags.To, "--undirected", "--relation", strings.Join(flags.Relations, ",")}, view.args()...)...)}
	case !response.Found:
		return []nextStep{suggest("what the start calls, to see where the recorded chain stops", "neighbors", response.FromMatches[0], view, "--direction", "out", "--format", "agent")}
	}
	last := response.Steps
	if len(last) == 0 {
		return nil
	}
	return []nextStep{suggest("blast radius of the path's end", "impact", last[len(last)-1].To, view)}
}

// pathHasDependencyEnd reports whether an end of the path is a manifest
// dependency record (symbol kind dependency).
func pathHasDependencyEnd(ends ...[]sem.SymbolRecord) bool {
	for _, symbols := range ends {
		for _, symbol := range symbols {
			if symbol.Kind == "dependency" {
				return true
			}
		}
	}
	return false
}

// pathEdge is one traversable relation from the walk's point of view.
type pathEdge struct {
	next     string
	relation *sem.RelationRecord
	against  bool
}

func buildPathResponse(snapshot sem.ProviderSnapshot, flags pathFlags, read lineReader) pathResponse {
	endpoints := graphEndpoints(snapshot)
	filePaths := snapshotFilePaths(snapshot)
	resolve := func(selector string) ([]sem.SymbolRecord, fieldsLeftAside) {
		ref := parseSymbolRef(selector, "", 0, "", snapshot.Header.RepoRoot, filePaths)
		matches := resolveFocusSymbols(snapshot.Symbols, ref)
		return matches, fieldsAside(snapshot.Symbols, ref, matches)
	}
	response := pathResponse{
		From: flags.From, To: flags.To, Relations: flags.Relations, MaxDepth: flags.MaxDepth,
		FromMatches: []neighborEndpoint{}, ToMatches: []neighborEndpoint{}, Steps: []pathStep{},
		PartialFailures: append([]sem.PartialFailure{}, snapshot.Header.PartialFailures...),
	}
	from, fromAside := resolve(flags.From)
	to, toAside := resolve(flags.To)
	response.fromAside, response.toAside = fromAside, toAside
	for _, symbol := range from {
		response.FromMatches = append(response.FromMatches, endpointForSymbol(symbol))
	}
	for _, symbol := range to {
		response.ToMatches = append(response.ToMatches, endpointForSymbol(symbol))
	}
	sortEndpoints(response.FromMatches)
	sortEndpoints(response.ToMatches)
	if len(from) == 0 || len(to) == 0 {
		return response
	}
	wanted := map[string]bool{}
	for _, relation := range flags.Relations {
		wanted[relation] = true
	}
	forward := map[string][]pathEdge{}
	backward := map[string][]pathEdge{}
	for index := range snapshot.Relations {
		relation := &snapshot.Relations[index]
		if !wanted[strings.ToUpper(relation.Type)] || relation.FromID == relation.ToID {
			continue
		}
		forward[relation.FromID] = append(forward[relation.FromID], pathEdge{next: relation.ToID, relation: relation})
		backward[relation.ToID] = append(backward[relation.ToID], pathEdge{next: relation.FromID, relation: relation, against: true})
	}
	ids := func(symbols []sem.SymbolRecord) []string {
		out := make([]string, 0, len(symbols))
		for _, symbol := range symbols {
			out = append(out, symbol.ID)
		}
		return out
	}
	adjacency := func(directions ...map[string][]pathEdge) func(string) []pathEdge {
		return func(id string) []pathEdge {
			var edges []pathEdge
			for _, direction := range directions {
				edges = append(edges, direction[id]...)
			}
			return edges
		}
	}
	var chain []pathEdge
	var start string
	switch {
	case flags.Undirected:
		response.Direction = "undirected"
		sources, targets := ids(from), ids(to)
		next := adjacency(forward, backward)
		start, chain = shortestPath(sources, targets, next, flags.MaxDepth)
		external := func(edge pathEdge) bool { return endpoints[edge.next].External }
		if slices.ContainsFunc(chain, external) {
			// Only a tie can displace the shortest path. Search up to its
			// length without external endpoints, including before routes rejoin.
			local := func(id string) []pathEdge { return slices.DeleteFunc(next(id), external) }
			if localStart, localChain := shortestPath(sources, targets, local, len(chain)); localStart != "" {
				start, chain = localStart, localChain
			} else {
				response.ViaExternal = true
			}
		}
	default:
		response.Direction = "forward"
		start, chain = shortestPath(ids(from), ids(to), adjacency(forward), flags.MaxDepth)
		if start == "" {
			if reverseStart, reverseChain := shortestPath(ids(to), ids(from), adjacency(forward), flags.MaxDepth); reverseStart != "" {
				response.Direction = "reverse"
				start, chain = reverseStart, reverseChain
				response.Note = "no recorded path runs from --from to --to; this one runs from --to to --from"
			}
		}
	}
	if start == "" {
		response.Direction = ""
		response.Note = "no recorded path within --max-depth; static relations can be incomplete, so this is not proof that none exists"
		if pathHasDependencyEnd(from, to) {
			// A manifest's dependency record is reached only by a file's
			// IMPORTS, never by a symbol, so no symbol-to-symbol path ends there.
			response.DependencyEnd = true
			response.Note = "a dependency record is linked only from the files that import the package (IMPORTS from a file), never from a symbol, so no path between symbols reaches it; impact on the record with --kind dependency lists those files"
		}
		return response
	}
	response.Found = true
	startEndpoint := endpointOrID(endpoints, start)
	response.Start = &startEndpoint
	current := start
	for _, edge := range chain {
		response.Steps = append(response.Steps, pathStep{
			From:       endpointOrID(endpoints, current),
			Relation:   edge.relation.Type,
			To:         endpointOrID(endpoints, edge.next),
			Confidence: edge.relation.Confidence,
			Resolution: edge.relation.Resolution,
			Detail:     relationDetail(*edge.relation),
			Line:       relationCallLine(read, *edge.relation),
			Against:    edge.against,
		})
		current = edge.next
	}
	response.Hops = len(response.Steps)
	return response
}

// shortestPath walks breadth first from every source at once and returns the
// source and the relations of the first path to reach a target, or "" and nil.
// Neighbours are visited in ID order, so equal-length paths tie the same way
// on every run.
func shortestPath(sources, targets []string, next func(string) []pathEdge, maxDepth int) (string, []pathEdge) {
	isTarget := map[string]bool{}
	for _, target := range targets {
		isTarget[target] = true
	}
	sort.Strings(sources)
	type visit struct {
		parent string
		edge   pathEdge
	}
	visited := map[string]visit{}
	origin := map[string]string{}
	frontier := make([]string, 0, len(sources))
	for _, source := range sources {
		if _, seen := origin[source]; seen {
			continue
		}
		origin[source] = source
		if isTarget[source] {
			return source, nil
		}
		frontier = append(frontier, source)
	}
	for depth := 0; depth < maxDepth && len(frontier) > 0; depth++ {
		var following []string
		for _, id := range frontier {
			edges := next(id)
			sort.SliceStable(edges, func(left, right int) bool {
				if edges[left].next != edges[right].next {
					return edges[left].next < edges[right].next
				}
				return edges[left].relation.Type < edges[right].relation.Type
			})
			for _, edge := range edges {
				if _, seen := origin[edge.next]; seen {
					continue
				}
				origin[edge.next] = origin[id]
				visited[edge.next] = visit{parent: id, edge: edge}
				if isTarget[edge.next] {
					var chain []pathEdge
					for at := edge.next; at != origin[id]; at = visited[at].parent {
						chain = append(chain, visited[at].edge)
					}
					for left, right := 0, len(chain)-1; left < right; left, right = left+1, right-1 {
						chain[left], chain[right] = chain[right], chain[left]
					}
					return origin[id], chain
				}
				following = append(following, edge.next)
			}
		}
		frontier = following
	}
	return "", nil
}

func writePathText(out io.Writer, response pathResponse) error {
	var err error
	defer func() {
		if err == nil {
			appendLookupWarnings(out, response.Warnings)
		}
	}()
	write := func(format string, args ...any) {
		if err == nil {
			_, err = fmt.Fprintf(out, format, args...)
		}
	}
	if len(response.FromMatches) == 0 || len(response.ToMatches) == 0 {
		missing := response.From
		if len(response.FromMatches) > 0 {
			missing = response.To
		}
		write("No symbol named %s. Find the name with `entire graph query` or `entire graph def`.\n", missing)
		return err
	}
	for _, end := range []struct {
		name  string
		aside fieldsLeftAside
	}{{"From", response.fromAside}, {"To", response.toAside}} {
		if end.aside.OtherFieldsTotal > 0 {
			write("%s: also %s; use a qualified name to select %s.\n", end.name, end.aside.list(), end.aside.pronoun())
		}
	}
	if !response.Found {
		write("No recorded path from %s to %s within %d hops over %s.\n", response.From, response.To, response.MaxDepth, strings.Join(response.Relations, ","))
		if response.DependencyEnd {
			write("Note: %s.\n", response.Note)
			return err
		}
		write("Static relations can be incomplete: this is not proof that no path exists. Try --undirected or --relation with more types.\n")
		return err
	}
	switch response.Direction {
	case "reverse":
		write("No recorded path from %s to %s; %s reaches %s in %d hop(s):\n", response.From, response.To, response.To, response.From, response.Hops)
	case "undirected":
		write("Path between %s and %s, %d hop(s), ignoring relation direction:\n", response.From, response.To, response.Hops)
	default:
		write("Path from %s to %s, %d hop(s):\n", response.From, response.To, response.Hops)
	}
	if len(response.Steps) == 0 && response.Start != nil {
		write("- %s (%s) is both ends\n", endpointDisplayName(*response.Start), endpointFileLine(*response.Start))
	}
	for position, step := range response.Steps {
		if position == 0 {
			write("  %s (%s)\n", endpointDisplayName(step.From), endpointFileLine(step.From))
		}
		arrow := step.Relation
		if step.Against {
			arrow = "<-" + arrow + "-"
		} else {
			arrow = "-" + arrow + "->"
		}
		site := ""
		if step.Detail != "" {
			site = fmt.Sprintf(" `%s`", step.Detail)
		}
		if step.Line > 0 {
			holder := step.From
			if step.Against {
				holder = step.To
			}
			site += fmt.Sprintf(" at %s:%d", holder.FilePath, step.Line)
		}
		location := endpointFileLine(step.To)
		if response.ViaExternal && step.To.External {
			if location != "" {
				location = ", " + location
			}
			location = "external symbol" + location
		}
		write("  %s %s (%s) [%s %.2f%s]\n", arrow, endpointDisplayName(step.To), location, step.Resolution, step.Confidence, site)
	}
	return err
}
