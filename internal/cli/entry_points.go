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

// `entry-points` lists where execution enters the code, from records the
// parsers already produce:
//
//   - route: a HANDLES_ROUTE, HANDLES_GRPC, HANDLES_GRAPHQL or HANDLES_TRPC
//     relation (handler -> route), a route symbol (a file-based route, handled
//     by its container), and any route endpoint no handler reaches;
//   - tool: a HANDLES_TOOL relation, or a tool symbol (handled by its
//     container);
//   - main: a function or method the parser named exactly `main`;
//   - job: a CI workflow job (symbol kind job), or a Kubernetes Job or CronJob
//     resource (the parser qualifies those `<kind>.<name>`).

const defaultEntryPointLimit = 100

// entryPointKinds are the --kind values, in answer order.
var entryPointKinds = []string{"route", "tool", "main", "job"}

var entryPointTitles = map[string]string{"route": "Routes", "tool": "Tools", "main": "Main functions", "job": "Jobs"}

// entryRouteProtocols maps a handler relation to its kind and protocol.
var entryRouteProtocols = map[string][2]string{
	"HANDLES_ROUTE":   {"route", "http"},
	"HANDLES_GRPC":    {"route", "grpc"},
	"HANDLES_GRAPHQL": {"route", "graphql"},
	"HANDLES_TRPC":    {"route", "trpc"},
	"HANDLES_TOOL":    {"tool", "tool"},
}

type entryPointFlags struct {
	graphLookupFlags
	Kinds        []string
	ExcludeTests bool
}

type entryPoint struct {
	Kind     string `json:"kind"`
	Protocol string `json:"protocol,omitempty"`
	// Name is the route, tool, job or function name.
	Name string `json:"name"`
	// Handler is the code that runs: the route's handler, the main
	// function, or the job's own definition.
	Handler    neighborEndpoint `json:"handler"`
	Confidence float64          `json:"confidence,omitempty"`
	Resolution string           `json:"resolution,omitempty"`
}

type entryPointResponse struct {
	Kinds           []string                `json:"kinds"`
	EntryPoints     []entryPoint            `json:"entry_points"`
	Total           int                     `json:"total"`
	ByKind          map[string]int          `json:"by_kind"`
	Truncated       bool                    `json:"truncated"`
	PartialFailures []sem.PartialFailure    `json:"partial_failures"`
	Warnings        []sem.ProviderWarning   `json:"warnings,omitempty"`
	Completeness    *sem.CompletenessReport `json:"completeness,omitempty"`
	NextSteps       []nextStep              `json:"next_steps,omitempty"`
}

func parseEntryPointFlags(args []string) (entryPointFlags, error) {
	flags := entryPointFlags{graphLookupFlags: newGraphLookupFlags(defaultEntryPointLimit)}
	for index := 0; index < len(args); index++ {
		next, ok, err := flags.parseShared("entry-points", args, index)
		if err != nil {
			return flags, err
		}
		if ok {
			index = next
			continue
		}
		switch args[index] {
		case "--kind":
			if index+1 >= len(args) {
				return flags, fmt.Errorf("--kind requires a value")
			}
			index++
			for _, part := range strings.Split(args[index], ",") {
				part = strings.ToLower(strings.TrimSpace(part))
				if part == "" {
					continue
				}
				known := false
				for _, kind := range entryPointKinds {
					known = known || kind == part
				}
				if !known {
					return flags, fmt.Errorf("entry-points --kind must be one of %s, got %q", strings.Join(entryPointKinds, ", "), part)
				}
				flags.Kinds = append(flags.Kinds, part)
			}
		case "--exclude-tests":
			flags.ExcludeTests = true
		default:
			return flags, fmt.Errorf("entry-points received unexpected argument %q", args[index])
		}
	}
	if len(flags.Kinds) == 0 {
		flags.Kinds = append([]string(nil), entryPointKinds...)
	}
	return flags, flags.validateFormat("entry-points")
}

func runEntryPoints(ctx context.Context, opts Options, args []string) error {
	flags, err := parseEntryPointFlags(args)
	if err != nil {
		return err
	}
	snapshot, ctx, err := loadGraphLookupSnapshot(ctx, opts, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	response := buildEntryPoints(snapshot, flags)
	response.NextSteps = entryPointNextSteps(response, flags)
	response.Completeness = walkCompleteness(snapshot)
	response.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), lookupWarnings(snapshot), func() []string {
		var paths []string
		for _, entry := range response.EntryPoints {
			if entry.Handler.FilePath != "" {
				paths = append(paths, entry.Handler.FilePath)
			}
		}
		return paths
	})
	if flags.Format == "json" {
		err = writeLookupJSON(opts.Stdout, response)
	} else {
		err = writeEntryPointsText(termsafe.NewWriter(opts.Stdout), response)
	}
	if err != nil {
		return err
	}
	if response.Total == 0 {
		return noMatchError("entry-points", "no %s entry points recorded", strings.Join(flags.Kinds, ", "))
	}
	return nil
}

func buildEntryPoints(snapshot sem.ProviderSnapshot, flags entryPointFlags) entryPointResponse {
	response := entryPointResponse{
		Kinds: flags.Kinds, EntryPoints: []entryPoint{}, ByKind: map[string]int{},
		PartialFailures: append([]sem.PartialFailure{}, snapshot.Header.PartialFailures...),
	}
	wanted := map[string]bool{}
	for _, kind := range flags.Kinds {
		wanted[kind] = true
	}
	endpoints := graphEndpoints(snapshot)
	markTestScopedEndpoints(endpoints, snapshot.Relations)
	var entries []entryPoint
	handled := map[string]bool{}
	for _, relation := range snapshot.Relations {
		kind, ok := entryRouteProtocols[relation.Type]
		if !ok {
			continue
		}
		handled[relation.ToID] = true
		if !wanted[kind[0]] {
			continue
		}
		target := endpointOrID(endpoints, relation.ToID)
		entries = append(entries, entryPoint{
			Kind: kind[0], Protocol: kind[1], Name: endpointDisplayName(target),
			Handler:    endpointOrID(endpoints, relation.FromID),
			Confidence: relation.Confidence, Resolution: relation.Resolution,
		})
	}
	if wanted["route"] {
		for _, external := range snapshot.Externals {
			if external.Kind == "route" && !handled[external.ID] {
				entries = append(entries, entryPoint{Kind: "route", Name: external.Value, Handler: endpointForExternal(external)})
			}
		}
	}
	// Relation-backed entries, by kind, name and handler, so a route symbol a
	// relation already reported is not listed twice.
	listed := map[string]bool{}
	for _, entry := range entries {
		listed[entry.Kind+"\x00"+entry.Name+"\x00"+entry.Handler.ID] = true
	}
	for _, symbol := range snapshot.Symbols {
		switch {
		case (wanted["route"] && symbol.Kind == "route") || (wanted["tool"] && symbol.Kind == "tool"):
			// A file-based route (Next.js, SvelteKit, Remix) or a tool is a
			// symbol whose container is the code that handles it.
			handler, ok := endpoints[symbol.ContainerID]
			if !ok {
				handler = endpoints[symbol.ID]
			}
			key := symbol.Kind + "\x00" + symbol.QualifiedName + "\x00" + handler.ID
			if listed[key] {
				continue
			}
			listed[key] = true
			protocol := "http"
			if symbol.Kind == "tool" {
				protocol = "tool"
			}
			entries = append(entries, entryPoint{Kind: symbol.Kind, Protocol: protocol, Name: symbol.QualifiedName, Handler: handler})
		case wanted["main"] && symbol.Name == "main" && (symbol.Kind == "function" || symbol.Kind == "method"):
			entries = append(entries, entryPoint{Kind: "main", Name: symbol.QualifiedName, Handler: endpoints[symbol.ID]})
		case wanted["job"] && symbol.Kind == "job":
			entries = append(entries, entryPoint{Kind: "job", Protocol: "ci", Name: symbol.QualifiedName, Handler: endpoints[symbol.ID]})
		case wanted["job"] && symbol.Kind == "resource" && (strings.HasPrefix(symbol.QualifiedName, "Job.") || strings.HasPrefix(symbol.QualifiedName, "CronJob.")):
			entries = append(entries, entryPoint{Kind: "job", Protocol: "kubernetes", Name: symbol.QualifiedName, Handler: endpoints[symbol.ID]})
		}
	}
	if flags.ExcludeTests {
		kept := entries[:0]
		for _, entry := range entries {
			if !endpointIsTest(entry.Handler) {
				kept = append(kept, entry)
			}
		}
		entries = kept
	}
	order := map[string]int{}
	for position, kind := range entryPointKinds {
		order[kind] = position
	}
	sort.SliceStable(entries, func(left, right int) bool {
		a, b := entries[left], entries[right]
		if a.Kind != b.Kind {
			return order[a.Kind] < order[b.Kind]
		}
		if a.Handler.FilePath != b.Handler.FilePath {
			return a.Handler.FilePath < b.Handler.FilePath
		}
		if a.Handler.StartLine != b.Handler.StartLine {
			return a.Handler.StartLine < b.Handler.StartLine
		}
		if a.Name != b.Name {
			return a.Name < b.Name
		}
		return a.Protocol < b.Protocol
	})
	for _, entry := range entries {
		response.ByKind[entry.Kind]++
	}
	response.Total = len(entries)
	if len(entries) > flags.Limit {
		entries = entries[:flags.Limit]
		response.Truncated = true
	}
	response.EntryPoints = entries
	return response
}

func entryPointNextSteps(response entryPointResponse, flags entryPointFlags) []nextStep {
	for _, entry := range response.EntryPoints {
		if entry.Handler.External || entry.Handler.FilePath == "" || entry.Handler.StartLine == 0 {
			continue
		}
		return []nextStep{suggest("what the first entry point calls", "neighbors", entry.Handler, flags.view(), "--direction", "out")}
	}
	return nil
}

func writeEntryPointsText(out io.Writer, response entryPointResponse) error {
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
	if response.Total == 0 {
		write("No %s entry points recorded.\n", strings.Join(response.Kinds, ", "))
		return err
	}
	current := ""
	for _, entry := range response.EntryPoints {
		if entry.Kind != current {
			current = entry.Kind
			write("%s (%d):\n", entryPointTitles[entry.Kind], response.ByKind[entry.Kind])
		}
		protocol := ""
		if entry.Protocol != "" && entry.Protocol != entry.Kind {
			protocol = entry.Protocol + " "
		}
		handler := ""
		if entry.Kind == "route" || entry.Kind == "tool" {
			if !entry.Handler.External {
				handler = " -> " + endpointDisplayName(entry.Handler)
			}
		}
		write("- %s%s%s (%s)\n", protocol, entry.Name, handler, endpointFileLine(entry.Handler))
	}
	if response.Truncated {
		write("- ... %d more (raise --limit)\n", response.Total-len(response.EntryPoints))
	}

	return err
}
