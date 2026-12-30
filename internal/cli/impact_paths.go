package cli

import (
	"cmp"
	"context"
	"fmt"
	"io"
	"math"
	"slices"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// A zero depth represents the explicit "all" spelling. Depths one and
// two keep the original overview and its focused cache reads.
func (f impactFlags) deepImpact() bool { return f.Depth == 0 || f.Depth > 2 }

type impactPathLimits struct {
	MaxNodes int `json:"max_nodes"`
	MaxEdges int `json:"max_edges"`
	MaxPaths int `json:"max_paths"`
	MaxSteps int `json:"max_path_steps"`
}

func defaultImpactPathLimits() impactPathLimits {
	return impactPathLimits{MaxNodes: 5000, MaxEdges: 20000, MaxPaths: 5000, MaxSteps: 20000}
}

type impactPathStep struct {
	FromID          string         `json:"from_id"`
	ToID            string         `json:"to_id"`
	Relation        string         `json:"relation"`
	Direction       string         `json:"direction"`
	Resolution      string         `json:"resolution"`
	Confidence      float64        `json:"confidence"`
	Evidence        []sem.Evidence `json:"evidence"`
	WarningCodes    []string       `json:"warning_codes,omitempty"`
	EvidenceDropped int            `json:"evidence_dropped,omitempty"`
}

type impactPath struct {
	Steps             []impactPathStep `json:"steps"`
	WeakestConfidence float64          `json:"weakest_confidence"`
}

type impactPathResult struct {
	Endpoint neighborEndpoint `json:"endpoint"`
	Paths    []impactPath     `json:"paths"`
}

type impactPathReport struct {
	Limits        impactPathLimits   `json:"limits"`
	Results       []impactPathResult `json:"results"`
	CoveringTests []impactPathResult `json:"covering_tests"`
	// Through lists the symbols the walk also started from: methods the focus
	// overrides or implements, and members of a focus type.
	Through               []neighborEndpoint `json:"through,omitempty"`
	VisitedNodes          int                `json:"visited_nodes"`
	ExaminedEdges         int                `json:"examined_edges"`
	RetainedPaths         int                `json:"retained_paths"`
	RetainedSteps         int                `json:"retained_steps"`
	DepthReached          bool               `json:"depth_reached,omitempty"`
	Truncated             bool               `json:"truncated"`
	StopReasons           []string           `json:"stop_reasons,omitempty"`
	IncompleteSourceGraph bool               `json:"incomplete_source_graph,omitempty"`
	CountsLowerBounds     bool               `json:"counts_lower_bounds"`
	EvidenceState         sem.EvidenceState  `json:"evidence_state"`
}

func (r *impactPathReport) stop(reason string) {
	r.StopReasons = append(r.StopReasons, reason)
	r.Truncated, r.CountsLowerBounds = true, true
	r.EvidenceState = sem.EvidenceRequiresVerification
}

func impactDependency(kind string) bool {
	switch kind {
	case "TESTS", "EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES":
		return true
	}
	return impactCallRelation(kind) || impactTypeRelation(kind)
}

// Order the original bytes directly, including non-UTF-8 paths. No key is
// derived from lossy JSON or by concatenating fields with a separator.
func compareImpactEvidence(a, b sem.Evidence) int {
	return cmp.Or(cmp.Compare(a.FilePath, b.FilePath), cmp.Compare(a.StartLine, b.StartLine),
		cmp.Compare(a.EndLine, b.EndLine), cmp.Compare(a.Kind, b.Kind), cmp.Compare(a.Detail, b.Detail))
}

func compareImpactEdges(a, b sem.RelationRecord) int {
	if n := cmp.Compare(a.ToID, b.ToID); n != 0 {
		return n
	}
	if n := cmp.Compare(a.FromID, b.FromID); n != 0 {
		return n
	}
	if n := cmp.Compare(b.Confidence, a.Confidence); n != 0 {
		return n
	}
	if n := cmp.Compare(a.Type, b.Type); n != 0 {
		return n
	}
	return cmp.Or(cmp.Compare(a.Resolution, b.Resolution), slices.CompareFunc(a.Evidence, b.Evidence, compareImpactEvidence),
		cmp.Compare(a.EvidenceDropped, b.EvidenceDropped), cmp.Compare(a.Reason, b.Reason), slices.Compare(a.WarningCodes, b.WarningCodes))
}

// Store relation indexes and sort only lists reached by this query.
// The source snapshot and its evidence stay read-only.
type impactGraphIndex struct {
	edges        []sem.RelationRecord
	incoming     map[string][]int
	tests        map[string]bool
	testPaths    map[string]bool
	excludeTests bool
}

// Explicit TESTS edges take precedence. For call-only coverage, require
// a test entry point as well as a test path. Helpers remain traversable.
func namedImpactTest(s sem.SymbolRecord) bool {
	if s.Kind != "function" && s.Kind != "method" && s.Kind != "test" {
		return false
	}
	if s.Kind == "test" {
		return true
	}
	if strings.HasSuffix(s.FilePath, ".go") {
		// Match the Go test driver's entry-point naming rule. A benchmark
		// is a terminal test target even though running it requires -bench.
		for _, prefix := range []string{"Test", "Fuzz", "Example", "Benchmark"} {
			if suffix, ok := strings.CutPrefix(s.Name, prefix); ok {
				first, _ := utf8.DecodeRuneInString(suffix)
				return !unicode.IsLower(first)
			}
		}
		return false
	}
	return strings.HasPrefix(s.Name, "test_") || strings.HasSuffix(s.Name, "_test") ||
		(strings.HasPrefix(s.Name, "test") && len(s.Name) > 4 && s.Name[4] >= 'A' && s.Name[4] <= 'Z')
}

func indexImpactPaths(ctx context.Context, snapshot sem.ProviderSnapshot, excludeTests bool) (impactGraphIndex, error) {
	g := impactGraphIndex{edges: snapshot.Relations, incoming: make(map[string][]int), tests: make(map[string]bool), testPaths: make(map[string]bool), excludeTests: excludeTests}
	bloodServices := make(map[string]bool)
	scoped := sem.TestScopedSymbolIDs(snapshot.Relations)
	for _, symbol := range snapshot.Symbols {
		if symbol.Language == "Blood" && symbol.Kind == "service" {
			bloodServices[symbol.ID] = true
		}
		// A test-scope helper maps to false: test code, but not a test.
		isTest, inScope := scoped[symbol.ID]
		if isConventionalTestPath(symbol.FilePath) || inScope {
			g.testPaths[symbol.ID] = true
			if namedImpactTest(symbol) && (!inScope || isTest) {
				g.tests[symbol.ID] = true
			}
		}
	}
	for i, edge := range g.edges {
		if err := ctx.Err(); err != nil {
			return g, err
		}
		// Mark even unconventional test locations before the walk. A CALLS
		// edge can reach the same test before its TESTS edge does.
		// A test-support marker names test code, not a test to run.
		if sem.IsTestSupportRelation(edge) {
			continue
		}
		if edge.Type == "TESTS" {
			g.tests[edge.FromID] = true
		}
		if impactDependency(edge.Type) || ((edge.Type == "RESOURCE_DEPENDS_ON" || edge.Type == "CONFIGURES") && bloodServices[edge.ToID]) {
			g.incoming[edge.ToID] = append(g.incoming[edge.ToID], i)
		}
	}
	return g, nil
}

func (g impactGraphIndex) allowed(edge sem.RelationRecord) bool {
	return !g.excludeTests || (!g.testPaths[edge.FromID] && !g.tests[edge.FromID])
}

func canonicalImpactEdges(edges []sem.RelationRecord) []sem.RelationRecord {
	for i, edge := range edges {
		if len(edge.Evidence) > 1 {
			edges[i].Evidence = slices.Clone(edge.Evidence)
			slices.SortFunc(edges[i].Evidence, compareImpactEvidence)
		}
	}
	slices.SortFunc(edges, compareImpactEdges)
	return edges
}

// The overview reads the edges touching the focus or its file, plus
// callers of direct callers. Calls into the symbols the focus is reached
// through count as direct. Canonical order fixes first-seen via choices.
func (g impactGraphIndex) overview(focus, file string, through []string) []sem.RelationRecord {
	var edges []sem.RelationRecord
	direct := map[string]bool{focus: true}
	targets := map[string]bool{focus: true}
	for _, id := range through {
		targets[id] = true
	}
	for target := range targets {
		for _, index := range g.incoming[target] {
			edge := g.edges[index]
			if impactCallRelation(edge.Type) {
				direct[edge.FromID] = true
			}
		}
	}
	for _, edge := range g.edges {
		if edge.FromID == focus || edge.ToID == focus ||
			(impactCallRelation(edge.Type) && targets[edge.ToID]) ||
			(edge.Type == "FILE_CHANGES_WITH" && (edge.FromID == file || edge.ToID == file)) ||
			(impactCallRelation(edge.Type) && direct[edge.ToID]) {
			edges = append(edges, edge)
		}
	}
	return canonicalImpactEdges(edges)
}

// Walk incoming dependencies breadth first. Each symbol is expanded once
// along its first shortest path. A diamond or repeated site contributes
// additional shortest explanations for that endpoint, without multiplying
// paths through all downstream nodes. Steps preserve the stored direction.
// Each symbol the focus is reached through starts the walk with the steps
// that lead to it, which count toward the depth.
func (g impactGraphIndex) traverse(ctx context.Context, focus string, through []impactThrough, endpoints map[string]neighborEndpoint, header *sem.SnapshotHeader, flags impactFlags) (impactPathReport, error) {
	limits := flags.PathLimits
	if limits == (impactPathLimits{}) {
		limits = defaultImpactPathLimits()
	}
	r := impactPathReport{Limits: limits, Results: []impactPathResult{}, CoveringTests: []impactPathResult{}, VisitedNodes: 1, EvidenceState: sem.EvidenceConfirmed}
	// A node's state is the weakest evidence along its path, so a result
	// reached through a partial hop never reads as confirmed.
	type node struct {
		id    string
		path  impactPath
		state sem.EvidenceState
		seed  bool
	}
	// Work is taken in order of path length. A seed's path already has
	// steps, so it waits for its level: in one FIFO queue it could reach a
	// node by a longer path first, and the shorter path is never expanded.
	levels := [][]node{{{focus, impactPath{WeakestConfidence: 1}, sem.EvidenceConfirmed, false}}}
	push := func(n node) {
		for len(levels) <= len(n.path.Steps) {
			levels = append(levels, nil)
		}
		levels[len(n.path.Steps)] = append(levels[len(n.path.Steps)], n)
	}
	// Index into the two sections by ID. Mark the focus separately so
	// a self-call or a back edge never turns it into its own dependent.
	// A seed is not a dependent of another seed (a super call never
	// dispatches to the focus), but it can still depend on the focus.
	positions := map[string]int{}
	seeds := map[string]bool{}
	bases := map[string]bool{}
	for _, t := range through {
		seeds[t.id] = true
		bases[t.id] = t.detail == impactThroughBaseDetail
		push(node{t.id, t.path(), t.state, true})
		r.Through = append(r.Through, endpoints[t.id])
	}
	for level := 0; level < len(levels); level++ {
		for next := 0; next < len(levels[level]); next++ {
			if err := ctx.Err(); err != nil {
				return r, err
			}
			current := levels[level][next]
			if flags.Depth > 0 && len(current.path.Steps) >= flags.Depth {
				r.DepthReached = true
				continue
			}
			depth := len(current.path.Steps) + 1
			var edges []sem.RelationRecord
			for _, index := range g.incoming[current.id] {
				// Another override of a base method is a sibling of the focus:
				// changing the focus never changes it or calls made to it.
				if current.seed && bases[current.id] && g.edges[index].Type == "OVERRIDES" {
					continue
				}
				if g.allowed(g.edges[index]) && !sem.RecursiveCall(g.edges[index]) {
					edges = append(edges, g.edges[index])
				}
			}
			for i, edge := range canonicalImpactEdges(edges) {
				if err := ctx.Err(); err != nil {
					return r, err
				}
				if r.ExaminedEdges >= limits.MaxEdges {
					r.stop("edge_bound")
					return r, nil
				}
				r.ExaminedEdges++
				id := edge.FromID
				endpoint, ok := endpoints[id]
				if !ok || id == focus || (current.seed && seeds[id]) || endpoint.External || impactNonCodeMention(edge, endpoint, header) {
					continue
				}
				// Jest and Vitest callbacks use the spec file as the TESTS source.
				// Keep that terminal endpoint without following other file edges.
				if endpoint.Kind == "file" && edge.Type != "TESTS" {
					continue
				}
				section := &r.Results
				if g.tests[id] {
					section = &r.CoveringTests
				}
				pos, seen := positions[id]
				if seen && len((*section)[pos].Paths[0].Steps) < depth {
					continue
				}
				if i > 0 && compareImpactEdges(edges[i-1], edge) == 0 {
					continue
				}
				if !seen && r.VisitedNodes >= limits.MaxNodes {
					r.stop("node_bound")
					return r, nil
				}
				if r.RetainedPaths >= limits.MaxPaths {
					r.stop("path_bound")
					return r, nil
				}
				if depth > limits.MaxSteps-r.RetainedSteps {
					r.stop("path_step_bound")
					return r, nil
				}
				step := impactPathStep{
					FromID: id, ToID: edge.ToID, Relation: edge.Type, Direction: "in", Resolution: edge.Resolution,
					Confidence: edge.Confidence, Evidence: edge.Evidence, EvidenceDropped: edge.EvidenceDropped,
					WarningCodes: edge.WarningCodes,
				}
				path := impactPath{Steps: make([]impactPathStep, depth), WeakestConfidence: math.Min(current.path.WeakestConfidence, edge.Confidence)}
				copy(path.Steps, current.path.Steps)
				path.Steps[depth-1] = step
				state := sem.WorstEvidenceState(current.state, sem.RelationEvidenceState(edge))
				if !seen {
					pos = len(*section)
					positions[id] = pos
					*section = append(*section, impactPathResult{Endpoint: endpoint})
					r.VisitedNodes++
					if !g.tests[id] {
						push(node{id, path, state, false})
					}
				}
				result := &(*section)[pos]
				result.Paths = append(result.Paths, path)
				r.RetainedPaths++
				r.RetainedSteps += depth
				r.EvidenceState = sem.WorstEvidenceState(r.EvidenceState, state)
			}
		}
	}
	return r, nil
}

func writeImpactPaths(out io.Writer, response impactResponse) {
	r := response.Traversal
	if r.Truncated {
		fmt.Fprintf(out, "Stopped (%s), counts are lower bounds.\n", strings.Join(r.StopReasons, ", "))
	}
	if r.IncompleteSourceGraph {
		fmt.Fprintln(out, "In-scope source failures make counts lower bounds.")
	}
	depth := strconv.Itoa(response.Depth)
	if response.Depth == 0 {
		depth = "all"
	}
	fmt.Fprintf(out, "%s — depth %s, %d nodes visited, %d edges examined, %d paths retained\n",
		formatImpactEntryLocation(impactEntry{Endpoint: *response.Focus}), depth, r.VisitedNodes, r.ExaminedEdges, r.RetainedPaths)
	if response.Degenerate {
		fmt.Fprintf(out, "%s: %s\n", impactDegenerateMarker, response.DegenerateReason)
	}
	fmt.Fprintln(out, "Static paths can miss dependencies. Verify changes against source and tests.")
	profileNote := ""
	if !response.Degenerate {
		profileNote = valueReferenceProfileNote(response.Profile, *response.Focus)
	}
	for _, note := range []string{profileNote, valueReferenceNote(response.Warnings, response.Focus.Name), inventoryMentionNote(response.Warnings)} {
		if note != "" {
			fmt.Fprintln(out, note)
		}
	}
	names := map[string]string{response.Focus.ID: termsafe.Line(endpointDisplayName(*response.Focus))}
	for _, endpoint := range r.Through {
		names[endpoint.ID] = termsafe.Line(endpointDisplayName(endpoint))
	}
	for _, result := range r.Results {
		names[result.Endpoint.ID] = termsafe.Line(endpointDisplayName(result.Endpoint))
	}
	section := func(title string, results []impactPathResult) {
		fmt.Fprintf(out, "\n%s (%d):\n", title, len(results))
		for i, result := range results {
			if response.textLimit > 0 && i >= response.textLimit {
				fmt.Fprintf(out, "- ... +%d more (use --format json for the full list)\n", len(results)-i)
				break
			}
			path := result.Paths[0]
			fmt.Fprintf(out, "- %s", formatImpactEntryLocation(impactEntry{Endpoint: result.Endpoint}))
			for i := len(path.Steps) - 1; i >= 0; i-- {
				step := path.Steps[i]
				if step.Direction == "out" {
					// The focus points at a symbol it is reached through.
					fmt.Fprintf(out, " <-%s- %s", step.Relation, names[step.FromID])
				} else {
					fmt.Fprintf(out, " -%s-> %s", step.Relation, names[step.ToID])
				}
			}
			fmt.Fprintf(out, " [confidence %g]\n", path.WeakestConfidence)
		}
	}
	section("Covering tests", r.CoveringTests)
	section("Dependents", r.Results)
	// Importers and specification references sit outside the symbol walk.
	sections := append(response.specificationSections(), specificationSection{"Importers", response.Importers})
	for _, item := range sections {
		if item.part == nil {
			continue
		}
		fmt.Fprintf(out, "\n%s (%d):\n", item.name, item.part.Total)
		for i, entry := range item.part.Entries {
			if response.textLimit > 0 && i >= response.textLimit {
				fmt.Fprintf(out, "- ... +%d more (use --format json for the full list)\n", item.part.Total-i)
				break
			}
			fmt.Fprintf(out, "- %s\n", formatImpactEntryLocation(entry))
		}
	}
}
