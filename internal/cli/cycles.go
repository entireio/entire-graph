package cli

import (
	"bufio"
	"cmp"
	"context"
	"fmt"
	"io"
	"slices"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

type cycleImport struct {
	From      string `json:"from"`
	To        string `json:"to"`
	Breakable bool   `json:"breakable"`
	Reason    string `json:"reason,omitempty"`
	Line      int    `json:"line,omitempty"`
}

type importComponent struct {
	ID     int           `json:"id"`
	Files  []string      `json:"files"`
	Cyclic bool          `json:"cyclic"`
	Edges  []cycleImport `json:"edges,omitempty"`
}

type componentLink struct {
	From   int          `json:"from"`
	To     int          `json:"to"`
	Count  int          `json:"edge_count"`
	Single *cycleImport `json:"single_edge,omitempty"`
}

type cyclesResponse struct {
	Cycles          []importComponent     `json:"cycles,omitzero"`
	Components      []importComponent     `json:"components,omitzero"`
	Links           []componentLink       `json:"links,omitzero"`
	PartialFailures []sem.PartialFailure  `json:"partial_failures"`
	Warnings        []sem.ProviderWarning `json:"warnings,omitempty"`
	NextSteps       []nextStep            `json:"next_steps,omitempty"`
}

// Both import commands require complete import evidence and cannot limit
// the list of files or edges before deciding their answer.
type importFlags struct {
	graphLookupFlags
	condensed       bool
	from, forbidden importScope
}

func parseImportFlags(command string, args []string) (importFlags, error) {
	flags := importFlags{graphLookupFlags: newGraphLookupFlags(0)}
	for i := 0; i < len(args); i++ {
		if command == "check-imports" && (args[i] == "--from" || args[i] == "--forbid-import") {
			value, next, err := searchFlagValue(args, i)
			if err != nil {
				return flags, err
			}
			path, err := parseImportScope(value)
			if err != nil {
				return flags, fmt.Errorf("%s %s: %w", command, args[i], err)
			}
			if args[i] == "--from" {
				flags.from = path
			} else {
				flags.forbidden = path
			}
			i = next
			continue
		}
		if command == "cycles" && args[i] == "--condensed" {
			flags.condensed = true
			continue
		}
		next, ok, err := flags.parseShared(args, i)
		if err != nil {
			return flags, err
		}
		if !ok || args[i] == "--limit" {
			return flags, fmt.Errorf("%s received unexpected argument %q", command, args[i])
		}
		if command == "check-imports" && args[i] == "--repo" && flags.Repo == "" {
			return flags, fmt.Errorf("%s --repo needs a directory", command)
		}
		i = next
	}
	if command == "check-imports" && (flags.from == "" || flags.forbidden == "") {
		return flags, fmt.Errorf("%s requires --from and --forbid-import", command)
	}
	if err := flags.validateFormat(command); err != nil {
		return flags, err
	}
	if flags.Profile != "full" {
		return flags, fmt.Errorf("%s requires --profile full for import evidence", command)
	}
	return flags, nil
}

func runCycles(ctx context.Context, opts Options, args []string) error {
	flags, err := parseImportFlags("cycles", args)
	if err != nil {
		return err
	}
	snapshot, _, err := loadGraphLookupSnapshot(ctx, opts, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	response := buildCycles(snapshot, flags.condensed)
	response.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), lookupWarnings(snapshot), func() []string {
		var paths []string
		for _, file := range snapshot.Files {
			paths = append(paths, file.Path)
		}
		return paths
	})
	if flags.Format == "json" {
		args := []string{"cycles"}
		reason := "list imports within cyclic components"
		if !flags.condensed {
			args = append(args, "--condensed")
			reason = "find single edges between components"
		}
		response.NextSteps = []nextStep{newNextStep(reason, append(args, flags.view().args()...)...)}
		return writeLookupJSON(opts.Stdout, response)
	}
	return writeCyclesText(termsafe.NewWriter(opts.Stdout), response)
}

// Project only recorded IMPORTS onto indexed files. Several imports may
// collapse to the same file pair. One eager site keeps that pair eager.
func fileImports(snapshot sem.ProviderSnapshot) ([]string, []cycleImport) {
	type endpoint struct {
		path     string
		callable bool
	}
	paths := make([]string, 0, len(snapshot.Files))
	files := make(map[string]endpoint, len(snapshot.Files))
	indexed := make(map[string]bool, len(snapshot.Files))
	for _, f := range snapshot.Files {
		files[f.ID] = endpoint{path: f.Path}
		indexed[f.Path] = true
		paths = append(paths, f.Path)
	}
	for _, symbol := range snapshot.Symbols {
		if indexed[symbol.FilePath] {
			files[symbol.ID] = endpoint{path: symbol.FilePath, callable: symbol.Kind == "function" || symbol.Kind == "method"}
		}
	}
	seen := make(map[[2]string]int)
	var edges []cycleImport
	for _, r := range snapshot.Relations {
		if r.Type != "IMPORTS" {
			continue
		}
		source := files[r.FromID]
		from, to := source.path, files[r.ToID].path
		if from == "" || to == "" {
			continue
		}
		edge := cycleImport{From: from, To: to}
		if source.callable {
			edge.Breakable, edge.Reason = true, "function"
		}
		for _, evidence := range r.Evidence {
			if evidence.Kind == "breakable_import" {
				edge.Breakable, edge.Reason, edge.Line = true, evidence.Detail, evidence.StartLine
			}
		}
		key := [2]string{from, to}
		if i, ok := seen[key]; ok {
			old := edges[i]
			if old.Breakable && (!edge.Breakable || edge.Line < old.Line || edge.Line == old.Line && edge.Reason < old.Reason) {
				edges[i] = edge
			}
			continue
		}
		seen[key] = len(edges)
		edges = append(edges, edge)
	}
	slices.Sort(paths)
	slices.SortFunc(edges, func(a, b cycleImport) int {
		return cmp.Or(cmp.Compare(a.From, b.From), cmp.Compare(a.To, b.To))
	})
	return paths, edges
}

// Kosaraju's two passes use explicit stacks so a long chain needs no
// recursion. Sorting the members and then the components makes their IDs
// independent of the provider's traversal order.
func importComponents(paths []string, edges []cycleImport) []importComponent {
	out, in := map[string][]string{}, map[string][]string{}
	for _, e := range edges {
		out[e.From] = append(out[e.From], e.To)
		in[e.To] = append(in[e.To], e.From)
	}
	seen := make(map[string]bool, len(paths))
	order := make([]string, 0, len(paths))
	var stack []string
	for _, start := range paths {
		if seen[start] {
			continue
		}
		seen[start] = true
		stack = append(stack, start)
		for len(stack) > 0 {
			last := len(stack) - 1
			v := stack[last]
			if len(out[v]) == 0 {
				order = append(order, v)
				stack = stack[:last]
				continue
			}
			next := out[v][0]
			out[v] = out[v][1:]
			if !seen[next] {
				seen[next] = true
				stack = append(stack, next)
			}
		}
	}
	var components []importComponent
	for _, start := range slices.Backward(order) {
		if !seen[start] {
			continue
		}
		delete(seen, start)
		stack = append(stack, start)
		var members []string
		for len(stack) > 0 {
			last := len(stack) - 1
			v := stack[last]
			stack = stack[:last]
			members = append(members, v)
			for _, next := range in[v] {
				if seen[next] {
					delete(seen, next)
					stack = append(stack, next)
				}
			}
		}
		slices.Sort(members)
		components = append(components, importComponent{Files: members})
	}
	slices.SortFunc(components, func(a, b importComponent) int { return cmp.Compare(a.Files[0], b.Files[0]) })
	return components
}

func buildCycles(snapshot sem.ProviderSnapshot, condensed bool) cyclesResponse {
	paths, edges := fileImports(snapshot)
	components := importComponents(paths, edges)
	owner := make(map[string]int, len(paths))
	for i, c := range components {
		components[i].ID = i + 1
		for _, path := range c.Files {
			owner[path] = i
		}
	}
	result := cyclesResponse{PartialFailures: append([]sem.PartialFailure{}, snapshot.Header.PartialFailures...)}
	links := map[[2]int]int{}
	if condensed {
		result.Links = []componentLink{}
	}
	for i, edge := range edges {
		from, to := owner[edge.From], owner[edge.To]
		if from == to {
			// This includes a singleton only when it really imports itself.
			components[from].Cyclic = true
			if !condensed {
				components[from].Edges = append(components[from].Edges, edge)
			}
		} else if condensed {
			key := [2]int{from, to}
			if j, ok := links[key]; ok {
				result.Links[j].Count++
				result.Links[j].Single = nil
			} else {
				links[key] = len(result.Links)
				result.Links = append(result.Links, componentLink{From: from + 1, To: to + 1, Count: 1, Single: &edges[i]})
			}
		}
	}
	if condensed {
		result.Components = append([]importComponent{}, components...)
		slices.SortFunc(result.Links, func(a, b componentLink) int {
			return cmp.Or(cmp.Compare(a.From, b.From), cmp.Compare(a.To, b.To))
		})
	} else {
		result.Cycles = []importComponent{}
		for _, c := range components {
			if c.Cyclic {
				result.Cycles = append(result.Cycles, c)
			}
		}
	}
	return result
}

func writeCyclesText(out io.Writer, response cyclesResponse) error {
	w := bufio.NewWriter(out)
	writeEdge := func(edge cycleImport) {
		fmt.Fprintf(w, "%s -> %s", termsafe.Line(edge.From), termsafe.Line(edge.To))
		if edge.Breakable {
			fmt.Fprintf(w, " [breakable: %s", termsafe.Line(edge.Reason))
			if edge.Line > 0 {
				fmt.Fprintf(w, ", line %d", edge.Line)
			}
			fmt.Fprint(w, "]")
		}
		fmt.Fprintln(w)
	}
	if response.Cycles != nil && len(response.Cycles) == 0 {
		fmt.Fprintln(w, "No import cycles recorded.")
	}
	for _, c := range response.Cycles {
		fmt.Fprintf(w, "Cycle %d\n", c.ID)
		for _, edge := range c.Edges {
			fmt.Fprint(w, "  ")
			writeEdge(edge)
		}
	}
	for _, c := range response.Components {
		fmt.Fprintf(w, "Component %d", c.ID)
		if c.Cyclic {
			fmt.Fprint(w, " [cyclic]")
		}
		fmt.Fprintln(w)
		for _, path := range c.Files {
			fmt.Fprintf(w, "  %s\n", termsafe.Line(path))
		}
	}
	for _, link := range response.Links {
		fmt.Fprintf(w, "%d -> %d  ", link.From, link.To)
		if link.Single != nil {
			fmt.Fprint(w, "[single edge] ")
			writeEdge(*link.Single)
		} else {
			fmt.Fprintf(w, "%d edges\n", link.Count)
		}
	}
	for _, failure := range response.PartialFailures {
		fmt.Fprintf(w, "Partial: %s %s\n", termsafe.Line(failure.Code), termsafe.Line(failure.FilePath))
	}
	appendLookupWarnings(w, response.Warnings)
	return w.Flush()
}
