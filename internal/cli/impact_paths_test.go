package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math/rand/v2"
	"os"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func impactEdge(from, to, kind string) sem.RelationRecord {
	return sem.RelationRecord{FromID: from, ToID: to, Type: kind, Resolution: "exact", Confidence: 1,
		Evidence: []sem.Evidence{{Kind: "site", FilePath: from + ".go", StartLine: 3, EndLine: 5}}}
}

func impactGraph(edges ...sem.RelationRecord) sem.ProviderSnapshot {
	s := sem.ProviderSnapshot{Relations: edges}
	seen := map[string]bool{}
	for _, edge := range edges {
		for _, id := range []string{edge.FromID, edge.ToID} {
			if !seen[id] {
				s.Symbols = append(s.Symbols, sem.SymbolRecord{ID: id, Name: id, QualifiedName: id, FilePath: id + ".go", Kind: "function", StartLine: 2})
				seen[id] = true
			}
		}
	}
	return s
}

func impactWalk(t *testing.T, s sem.ProviderSnapshot, args ...string) impactResponse {
	t.Helper()
	f, err := parseImpactFlags(append([]string{"--symbol", "Root", "--depth", "all"}, args...))
	if err != nil {
		t.Fatal(err)
	}
	response, err := buildImpactAnalysis(t.Context(), s, f, nil)
	if err != nil || response.Traversal == nil {
		t.Fatalf("impact: %v, %#v", err, response)
	}
	return response
}

func TestImpactPathsFourCallsAndCycle(t *testing.T) {
	s := impactGraph(impactEdge("B", "Root", "CALLS"), impactEdge("C", "B", "CALLS"), impactEdge("D", "C", "CALLS"),
		impactEdge("E", "D", "CALLS"), impactEdge("Root", "E", "CALLS"), impactEdge("TestE", "E", "TESTS"))
	shallow := impactWalk(t, s, "--depth", "3").Traversal
	if len(shallow.Results) != 3 || len(shallow.CoveringTests) != 0 || !shallow.DepthReached || shallow.Truncated || shallow.CountsLowerBounds || len(shallow.StopReasons) != 0 {
		t.Fatalf("depth: %+v", shallow)
	}
	response := impactWalk(t, s)
	r := response.Traversal
	if r.Truncated || r.VisitedNodes != 6 || len(r.Results) != 4 || len(r.CoveringTests) != 1 {
		t.Fatalf("closure: %+v", r)
	}
	path := r.CoveringTests[0].Paths[0]
	if len(path.Steps) != 5 {
		t.Fatalf("path: %+v", path)
	}
	for i, step := range path.Steps {
		edge := s.Relations[[]int{0, 1, 2, 3, 5}[i]]
		if step.FromID != edge.FromID || step.ToID != edge.ToID || step.Relation != edge.Type || step.Direction != "in" || step.Resolution != "exact" || step.Confidence != edge.Confidence || !slices.Equal(step.Evidence, edge.Evidence) {
			t.Fatalf("step %d: %+v", i, step)
		}
	}
	if got := string(boundedImpactText(response, 4096)); !strings.Contains(got, "Covering tests (1)") || !strings.Contains(got, "TestE (TestE.go:2) -TESTS-> E -CALLS-> D -CALLS-> C -CALLS-> B -CALLS-> Root") {
		t.Fatal(got)
	}
}

func TestImpactPathsDiamondRenderSitesAndShuffle(t *testing.T) {
	// Two inferred targets for the same call, then a diamond through
	// component callers. The other possible target is not a caller.
	inferred := impactEdge("B", "Root", "CALLS")
	inferred.Confidence, inferred.Resolution = .55, "type_inferred"
	candidate := inferred
	candidate.ToID = "OtherTarget"
	render := impactEdge("Page", "B", "CALLS")
	render.Evidence = []sem.Evidence{{Kind: "jsx", FilePath: "ui.tsx", StartLine: 7}, {Kind: "jsx", FilePath: "ui.tsx", StartLine: 4}}
	second := render
	second.Evidence = []sem.Evidence{{Kind: "vue", FilePath: "ui.vue", StartLine: 21}}
	s := impactGraph(inferred, candidate, impactEdge("C", "Root", "CALLS"), render, second, second,
		impactEdge("Page", "C", "CALLS"), impactEdge("TestPage", "Page", "TESTS"))
	want := impactWalk(t, s)
	r := want.Traversal
	if len(r.Results) != 3 || r.Results[2].Endpoint.ID != "Page" || len(r.Results[2].Paths) != 3 || len(r.CoveringTests) != 1 || r.Truncated {
		t.Fatalf("diamond: %+v", r)
	}
	path := r.Results[2].Paths[0]
	if path.WeakestConfidence != .55 || path.Steps[0].Resolution != "type_inferred" || path.Steps[1].Evidence[0].StartLine != 4 || render.Evidence[0].StartLine != 7 {
		t.Fatalf("lost inference or changed input: %+v", path)
	}
	rng := rand.New(rand.NewPCG(48, 16))
	for range 20 {
		rng.Shuffle(len(s.Relations), func(i, j int) { s.Relations[i], s.Relations[j] = s.Relations[j], s.Relations[i] })
		rng.Shuffle(len(s.Symbols), func(i, j int) { s.Symbols[i], s.Symbols[j] = s.Symbols[j], s.Symbols[i] })
		if got := impactWalk(t, s); !reflect.DeepEqual(got, want) {
			t.Fatalf("shuffle changed output: %+v", got)
		}
	}
}

func TestImpactPathsPolicyAndTestOnlyRoutes(t *testing.T) {
	for _, relation := range []string{"CONTAINS", "FILE_CHANGES_WITH", "SIMILAR_TO", "DATA_FLOWS", "IMPORTS"} {
		s := impactGraph(impactEdge("Bridge", "Root", relation), impactEdge("Unrelated", "Bridge", "CALLS"))
		response := impactWalk(t, s)
		if response.Traversal.VisitedNodes != 1 || !strings.Contains(string(boundedImpactText(response, 4096)), "Verify changes") {
			t.Fatalf("%s: %+v", relation, response)
		}
	}
	for _, relation := range []string{"CONSTRUCTS", "ASYNC_CALLS", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES"} {
		s := impactGraph(impactEdge("Bridge", "Root", relation), impactEdge("TestCase", "Bridge", "TESTS"), impactEdge("TestCase", "Bridge", "CALLS"),
			impactEdge("Unrelated", "TestCase", "CALLS"), impactEdge("TestFallback_test", "Bridge", "CALLS"), impactEdge("Leak", "TestFallback_test", "CALLS"))
		r := impactWalk(t, s).Traversal
		if len(r.Results) != 1 || len(r.CoveringTests) != 2 || len(r.CoveringTests[0].Paths) != 2 || r.Truncated {
			t.Fatalf("%s: %+v", relation, r)
		}
		if got := impactWalk(t, s, "--exclude-tests").Traversal; got.VisitedNodes != 2 || len(got.CoveringTests) != 0 {
			t.Fatalf("%s leaked tests: %+v", relation, got)
		}
	}
}

func TestImpactPathsHubBudgets(t *testing.T) {
	var edges []sem.RelationRecord
	for i := range 60 {
		edges = append(edges, impactEdge(fmt.Sprintf("user%02d", i), "Root", "CALLS"))
	}
	s := impactGraph(edges...)
	for _, tt := range []struct{ flag, reason string }{{"--max-nodes", "node_bound"}, {"--max-edges", "edge_bound"}, {"--max-paths", "path_bound"}, {"--max-path-steps", "path_step_bound"}} {
		t.Run(tt.flag, func(t *testing.T) {
			response := impactWalk(t, s, tt.flag, "4")
			r := response.Traversal
			if !r.Truncated || !r.CountsLowerBounds || !slices.Equal(r.StopReasons, []string{tt.reason}) || r.VisitedNodes > r.Limits.MaxNodes || r.ExaminedEdges > r.Limits.MaxEdges || r.RetainedPaths > r.Limits.MaxPaths || r.RetainedSteps > r.Limits.MaxSteps {
				t.Fatalf("budget: %+v", r)
			}
			if text := string(boundedImpactText(response, 200)); !strings.Contains(text, tt.reason) || !strings.Contains(text, "lower bounds") {
				t.Fatal(text)
			}
			slices.Reverse(s.Relations)
			if got := impactWalk(t, s, tt.flag, "4"); !reflect.DeepEqual(response, got) {
				t.Fatalf("budget varied with order: %+v", got.Traversal)
			}
		})
	}
	if got := impactWalk(t, s, "--max-paths", "60").Traversal; got.Truncated || got.RetainedPaths != 60 {
		t.Fatalf("false stop at exact bound: %+v", got)
	}
}

func TestImpactPathsParsingAndCancellation(t *testing.T) {
	for _, args := range [][]string{{"--depth", "0"}, {"--depth", "-4"}, {"--depth", "unlimited"}, {"--depth"}, {"--max-nodes", "3"}, {"--depth", "all", "--max-paths", "0"}} {
		if _, err := parseImpactFlags(append([]string{"--symbol", "Root"}, args...)); err == nil {
			t.Fatalf("accepted %q", args)
		}
	}
	s := impactGraph(impactEdge("B", "Root", "CALLS"))
	f, err := parseImpactFlags([]string{"--symbol", "Root", "--depth", strconv.Itoa(int(^uint(0) >> 1))})
	if err != nil || len(impactLookupFocus(f, ".").focus.Hops) > 0 {
		t.Fatalf("large depth: %v", err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := buildImpactAnalysis(ctx, s, f, nil); !errors.Is(err, context.Canceled) {
		t.Fatalf("cancel: %v", err)
	}
}

func impactPathRepo(t *testing.T) string {
	t.Helper()
	repo := engineFixtureRepo(t)
	write(t, repo, "chain.go", "package sample\nfunc Middle() { Caller() }\nfunc Handler() { Middle() }\nfunc Route() { Handler() }\n")
	write(t, repo, "chain_test.go", "package sample\nimport \"testing\"\nfunc TestRoute(t *testing.T) { Route() }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "chain")
	return repo
}

func TestImpactPathsCachedHead(t *testing.T) {
	repo := impactPathRepo(t)
	dir := t.TempDir()
	for _, depth := range []string{"2", "all", "4"} {
		var out bytes.Buffer
		err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo, PluginDataDir: dir}, Version: "impact-test", Stdout: &out}, []string{"impact", "--symbol", "Callee", "--depth", depth, "--head", "--format", "json", "--cache-dir", dir})
		var got impactResponse
		if err != nil || json.Unmarshal(out.Bytes(), &got) != nil {
			t.Fatalf("depth %s: %v, %s", depth, err, out.String())
		}
		switch depth {
		case "2":
			if got.Traversal != nil || got.Callers.Total != 2 {
				t.Fatal(out.String())
			}
		case "all":
			if !got.IndexCacheHit || got.Traversal == nil || len(got.Traversal.CoveringTests) != 1 || got.Traversal.CoveringTests[0].Endpoint.Name != "TestRoute" {
				t.Fatal(out.String())
			}
		case "4":
			if got.Traversal == nil || len(got.Traversal.Results) != 4 || len(got.Traversal.CoveringTests) != 0 {
				t.Fatal(out.String())
			}
		}
	}
}

func TestDefaultImpactPathBudgets(t *testing.T) {
	repo := impactPathRepo(t)
	for _, flags := range [][]string{nil, {"--max-nodes", "2"}, {"--max-edges", "2"}, {"--max-paths", "2"}, {"--max-path-steps", "2"}} {
		args := append([]string{"impact", "--symbol", "Callee", "--depth", "all", "--format", "json", "--no-cache"}, flags...)
		out, diag, err := runEngineCommand(t, repo, "", args)
		var got impactResponse
		if err != nil || json.Unmarshal(out, &got) != nil || got.Traversal == nil {
			t.Fatalf("%v, %s %s", err, diag, out)
		}
		limited := len(flags) > 0
		if got.Traversal.Truncated != limited || got.Traversal.CountsLowerBounds != limited {
			t.Fatalf("flags %v: %+v", flags, got.Traversal)
		}
	}
}

func TestImpactPathsTestHelperAndOverview(t *testing.T) {
	s := impactGraph(impactEdge("Setup", "Root", "CALLS"), impactEdge("TestConsumer", "Setup", "CALLS"), impactEdge("TestSuite", "Setup", "TESTS"), impactEdge("TestCaller", "TestSuite", "CALLS"), impactEdge("Root", "Data", "DATA_FLOWS"), impactEdge("Typed", "Root", "USES_TYPE"))
	for i := range s.Symbols {
		if s.Symbols[i].ID == "Setup" || strings.HasPrefix(s.Symbols[i].ID, "Test") {
			s.Symbols[i].FilePath = "helpers_test.go"
		}
	}
	deep := impactWalk(t, s)
	if len(deep.Traversal.CoveringTests) != 2 || len(deep.Traversal.Results) != 2 {
		t.Fatalf("helper not expanded: %+v", deep.Traversal)
	}
	if r := impactWalk(t, s, "--exclude-tests").Traversal; len(r.CoveringTests) != 0 || len(r.Results) != 1 {
		t.Fatalf("excluded helpers: %+v", r)
	}
	for _, focus := range []string{"Root", "Setup", "TestSuite"} {
		f, err := parseImpactFlags([]string{"--symbol", focus, "--depth", "2"})
		if err != nil {
			t.Fatal(err)
		}
		base, err := buildImpactAnalysis(t.Context(), s, f, nil)
		if err != nil {
			t.Fatal(err)
		}
		got := impactWalk(t, s, "--symbol", focus)
		if len(got.Traversal.CoveringTests) == 0 {
			t.Errorf("%s lost test callers", focus)
		}
		if !reflect.DeepEqual(base.Callers, got.Callers) || !reflect.DeepEqual(base.Callees, got.Callees) || !reflect.DeepEqual(base.DataFlows, got.DataFlows) || !reflect.DeepEqual(base.CoChanges, got.CoChanges) || !reflect.DeepEqual(base.TypeConsumers, got.TypeConsumers) {
			t.Errorf("%s overview changed", focus)
		}
	}
}

func TestImpactPathsFileTestsAreTerminal(t *testing.T) {
	s := impactGraph(impactEdge("A", "Root", "CALLS"), impactEdge("Unrelated", "A", "IMPORTS"))
	s.Files = []sem.FileRecord{{ID: "spec", Path: "inline.spec.ts", Language: "TypeScript"}}
	s.Relations = append(s.Relations, impactEdge("spec", "A", "TESTS"), impactEdge("spec", "Root", "CALLS"), impactEdge("Unrelated", "spec", "CALLS"))
	response := impactWalk(t, s)
	r := response.Traversal
	if len(r.Results) != 1 || len(r.CoveringTests) != 1 || r.CoveringTests[0].Endpoint.ID != "spec" || len(r.CoveringTests[0].Paths[0].Steps) != 2 {
		t.Fatalf("expected only an explicit file test via A: %+v", r)
	}
	if text := string(boundedImpactText(response, 4096)); !strings.Contains(text, "inline.spec.ts) -TESTS-> A -CALLS-> Root") {
		t.Fatal(text)
	}
	if got := impactWalk(t, s, "--exclude-tests").Traversal; len(got.CoveringTests) != 0 || got.VisitedNodes != 2 {
		t.Fatalf("excluded file: %+v", got)
	}
}

func TestImpactPathsInlineSpec(t *testing.T) {
	repo := engineFixtureRepo(t)
	for _, name := range []string{"models.ts", "inline.spec.ts"} {
		src, err := os.ReadFile("../sem/testdata/vue-specs/" + name)
		if err != nil {
			t.Fatal(err)
		}
		write(t, repo, name, string(src))
	}
	args := []string{"impact", "--symbol", "persist", "--depth", "all", "--format", "json", "--no-cache"}
	out, diag, err := runEngineCommand(t, repo, "", args)
	var got impactResponse
	if err != nil || json.Unmarshal(out, &got) != nil || got.Traversal == nil || len(got.Traversal.CoveringTests) != 1 {
		t.Fatalf("%v, %s %s", err, diag, out)
	}
	test := got.Traversal.CoveringTests[0]
	step := test.Paths[0].Steps[0]
	if test.Endpoint.Kind != "file" || test.Endpoint.FilePath != "inline.spec.ts" || step.Relation != "TESTS" || len(step.Evidence) == 0 || step.Evidence[0].StartLine != 3 {
		t.Fatalf("%+v", test)
	}
}

func TestImpactPathsIncompleteGraph(t *testing.T) {
	s := impactGraph(impactEdge("A", "Root", "CALLS"), impactEdge("B", "Root", "CALLS"))
	for i := range s.Symbols {
		s.Symbols[i].Language = "Go"
	}
	baseline := impactWalk(t, s)
	s.Header.Stats.CompletenessLevel = "degraded"
	s.Files = []sem.FileRecord{{Path: "broken.py", Language: "Python"}, {Path: "broken.go", Language: "Go"}}
	s.Header.PartialFailures = []sem.PartialFailure{{FilePath: "broken.py", Code: "E_PARSE_ERROR"}}
	unrelated := impactWalk(t, s)
	if unrelated.CompletenessScope.OtherFailures != 1 || !reflect.DeepEqual(unrelated.Traversal, baseline.Traversal) || unrelated.EvidenceState != baseline.EvidenceState {
		t.Fatalf("unrelated failure changed traversal: %+v", unrelated.Traversal)
	}
	s.Header.PartialFailures = append(s.Header.PartialFailures, sem.PartialFailure{FilePath: "broken.go", Code: "E_PARSE_ERROR"})
	response := impactWalk(t, s)
	r := response.Traversal
	if !r.IncompleteSourceGraph || !r.CountsLowerBounds || r.Truncated || len(r.StopReasons) != 0 || r.EvidenceState != sem.EvidenceRequiresVerification || len(r.Results) != 2 {
		t.Fatalf("missing partial disclosure: %+v", r)
	}
	if text := string(boundedImpactText(response, 4096)); strings.Contains(text, "Stopped") || !strings.Contains(text, "lower bounds") {
		t.Fatal(text)
	}
	limited := impactWalk(t, s, "--max-nodes", "2").Traversal
	if !limited.IncompleteSourceGraph || !limited.Truncated || !slices.Equal(limited.StopReasons, []string{"node_bound"}) {
		t.Fatalf("budget stops: %+v", limited)
	}
}

func TestImpactPathsNamedTests(t *testing.T) {
	for _, tc := range []struct {
		path, name string
		want       bool
	}{
		{"x_test.go", "TestPath", true}, {"x_test.go", "Testing", false}, {"x_test.go", "Testé", false},
		{"x_test.go", "FuzzDecode", true}, {"x_test.go", "Example", true}, {"x_test.go", "ExampleClient_Open", true},
		{"x_test.go", "BenchmarkLoad", true}, {"x_test.go", "Benchmarking", false},
		{"tests/x.py", "test_read", true}, {"tests/x.py", "helper", false},
		{"x.spec.js", "testChange", true}, {"x.spec.js", "change_test", true}, {"x.spec.js", "testingHelper", false},
	} {
		if got := namedImpactTest(sem.SymbolRecord{FilePath: tc.path, Name: tc.name, Kind: "function"}); got != tc.want {
			t.Errorf("%s %s got %t, want %t", tc.path, tc.name, got, tc.want)
		}
	}
}

// A recursive self-call is listed with the other edges but never counts:
// impact, its deep walk, risk and neighbors answer exactly as for the same
// graph without self-calls, and a function whose only caller is itself
// reports none. Mutual recursion is two ordinary edges and still counts.
func TestRecursiveCallNeverCounts(t *testing.T) {
	recursive := func(id string) sem.RelationRecord {
		r := impactEdge(id, id, "CALLS")
		r.Evidence = []sem.Evidence{{Kind: sem.RecursiveEvidence, FilePath: id + ".go", StartLine: 2, EndLine: 5, Detail: id}}
		return r
	}
	base := []sem.RelationRecord{
		impactEdge("B", "Root", "CALLS"), impactEdge("E", "B", "CALLS"), impactEdge("Root", "C", "CALLS"),
		impactEdge("C", "D", "CALLS"), impactEdge("D", "C", "CALLS"),
	}
	plain := impactGraph(base...)
	looped := impactGraph(append(slices.Clone(base), recursive("Root"), recursive("B"), recursive("C"))...)
	same := func(what string, want, got any) {
		t.Helper()
		w, _ := json.Marshal(want)
		g, _ := json.Marshal(got)
		if !bytes.Equal(w, g) {
			t.Errorf("%s with self-calls:\n got %s\nwant %s", what, g, w)
		}
	}
	for _, focus := range []string{"Root", "C"} {
		for _, depth := range []string{"2", "all"} {
			f, err := parseImpactFlags([]string{"--symbol", focus, "--depth", depth})
			if err != nil {
				t.Fatal(err)
			}
			want, err := buildImpactAnalysis(t.Context(), plain, f, nil)
			if err != nil {
				t.Fatal(err)
			}
			got, err := buildImpactAnalysis(t.Context(), looped, f, nil)
			if err != nil {
				t.Fatal(err)
			}
			same("impact "+focus+" depth "+depth, want, got)
		}
		flags := neighborFlags{Symbol: focus, Relation: "CALLS", Direction: "both", Depth: 2, Limit: 10}
		same("neighbors "+focus, buildNeighborResponseFromReader(plain, flags, nil), buildNeighborResponseFromReader(looped, flags, nil))
		item := riskChangedEntity{change: sem.EntityChange{Type: "body_changed", Kind: "function", Name: focus, AfterStartLine: 2}, path: focus + ".go", language: "Go", assessable: true}
		same("risk "+focus, buildRiskEntry(plain, item, nil, true, ""), buildRiskEntry(looped, item, nil, true, ""))
	}
	// C and D call each other: each is the other's caller and callee.
	mutual := buildNeighborResponseFromReader(looped, neighborFlags{Symbol: "D", Relation: "CALLS", Direction: "both", Depth: 1, Limit: 10}, nil)
	if len(mutual.Matches) != 1 || len(mutual.Matches[0].Incoming) != 1 || len(mutual.Matches[0].Outgoing) != 1 {
		t.Fatalf("mutual recursion: %+v", mutual.Matches)
	}
	// A function whose only caller is itself has no callers and no callees.
	alone := impactGraph(recursive("Root"))
	f, err := parseImpactFlags([]string{"--symbol", "Root"})
	if err != nil {
		t.Fatal(err)
	}
	response, err := buildImpactAnalysis(t.Context(), alone, f, nil)
	if err != nil {
		t.Fatal(err)
	}
	if reason := impactDegenerateReason(response); response.Callers.Direct != 0 || response.Callers.Transitive != 0 || response.Callees.Total != 0 || reason == "" {
		t.Fatalf("lone recursive function: callers %+v callees %+v degenerate %q", response.Callers, response.Callees, reason)
	}
	neighbors := buildNeighborResponseFromReader(alone, neighborFlags{Symbol: "Root", Relation: "CALLS", Direction: "both", Depth: 2, Limit: 10}, nil)
	if len(neighbors.Matches) != 1 || len(neighbors.Matches[0].Incoming)+len(neighbors.Matches[0].Outgoing)+len(neighbors.Matches[0].Paths) != 0 {
		t.Fatalf("lone recursive neighbors: %+v", neighbors.Matches)
	}
}

// recursionRepo holds Fact, called by Use and by itself; Lone, called only
// by itself; and Tree, a component that renders itself and is rendered by
// App. The second commit changes Lone's body.
func recursionRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Recursion Test")
	git(t, repo, "config", "user.email", "recursion@example.invalid")
	write(t, repo, "use.go", "package calc\n\nfunc Use() int { return Fact(3) }\n")
	lone := "package calc\n\nfunc Fact(n int) int {\n\tif n < 2 {\n\t\treturn 1\n\t}\n\treturn n * Fact(n-1)\n}\n\nfunc Lone(n int) int {\n\tif n == 0 {\n\t\treturn 0\n\t}\n\treturn Lone(n - 1)\n}\n"
	write(t, repo, "calc.go", lone)
	write(t, repo, "tree.jsx", "export function Tree({ node }) {\n  return (\n    <ul>\n      {node.children.map((c) => <Tree node={c} />)}\n    </ul>\n  );\n}\n\nexport function App() {\n  return <Tree node={{ children: [] }} />;\n}\n")
	contextAncestorCommit(t, repo, "base")
	write(t, repo, "calc.go", strings.Replace(lone, "return 0\n", "return 1\n", 1))
	contextAncestorCommit(t, repo, "change")
	return repo
}

// Every command that walks call edges, by name, on a function that calls
// itself: the self-call never counts as a caller, callee or dependent, a
// function whose only caller is itself reports none, a path never runs
// through it and a context answer spends no slot on it. The snapshot lists
// each self-call once, with the recursive mark first, in every profile that
// emits calls; a component rendering itself carries the same mark.
func TestRecursiveCallEveryCommand(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "1")
	repo := recursionRepo(t)
	run := func(t *testing.T, args ...string) map[string]any {
		t.Helper()
		out, err := runCLIInRepo(t, repo, append(args, "--repo", repo, "--format", "json")...)
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, out)
		}
		var decoded map[string]any
		if err := json.Unmarshal([]byte(out), &decoded); err != nil {
			t.Fatalf("%v: %v\n%s", args, err, out)
		}
		return decoded
	}
	number := func(v any, path ...string) float64 {
		for _, key := range path {
			v, _ = v.(map[string]any)[key]
		}
		n, _ := v.(float64)
		return n
	}
	list := func(v any, key string) []any {
		m, _ := v.(map[string]any)
		items, _ := m[key].([]any)
		return items
	}
	cases := map[string]func(t *testing.T){
		"snapshot": func(t *testing.T) {
			for _, profile := range []string{"fast", "full"} {
				out, err := runCLIInRepo(t, repo, "snapshot", "--repo", repo, "--format", "ndjson", "--profile", profile)
				if err != nil {
					t.Fatalf("%s: %v", profile, err)
				}
				var selves []string
				for line := range strings.SplitSeq(strings.TrimSpace(out), "\n") {
					var r struct {
						RecordType string `json:"record_type"`
						FromID     string `json:"from_id"`
						ToID       string `json:"to_id"`
						Type       string `json:"type"`
						Evidence   []struct {
							Kind string `json:"kind"`
						} `json:"evidence"`
					}
					if err := json.Unmarshal([]byte(line), &r); err != nil {
						t.Fatal(err)
					}
					if r.RecordType != "relation" || r.FromID != r.ToID || r.Type != "CALLS" {
						continue
					}
					if len(r.Evidence) == 0 || r.Evidence[0].Kind != sem.RecursiveEvidence {
						t.Errorf("%s: unmarked self-call %s", profile, line)
					}
					selves = append(selves, r.FromID[strings.Index(r.FromID, ":")+1:])
				}
				slices.Sort(selves)
				if got := strings.Join(selves, " "); got != "Go:calc.go:function:Fact Go:calc.go:function:Lone JavaScript:tree.jsx:function:Tree" {
					t.Errorf("%s self-calls: %s", profile, got)
				}
			}
		},
		"impact": func(t *testing.T) {
			for _, extra := range [][]string{nil, {"--head"}, {"--depth", "all"}, {"--head", "--depth", "all"}} {
				fact := run(t, append([]string{"impact", "--symbol", "Fact"}, extra...)...)
				if number(fact, "callers", "total") != 1 || number(fact, "callees", "total") != 0 {
					t.Errorf("impact Fact %v: callers %v callees %v", extra, fact["callers"], fact["callees"])
				}
				lone := run(t, append([]string{"impact", "--symbol", "Lone"}, extra...)...)
				if number(lone, "callers", "total") != 0 || number(lone, "callees", "total") != 0 || lone["degenerate"] != true {
					t.Errorf("impact Lone %v: callers %v callees %v degenerate %v", extra, lone["callers"], lone["callees"], lone["degenerate"])
				}
			}
		},
		"neighbors": func(t *testing.T) {
			for _, extra := range [][]string{nil, {"--head"}, {"--depth", "2"}} {
				for symbol, want := range map[string]int{"Fact": 1, "Lone": 0, "Tree": 1} {
					matches := list(run(t, append([]string{"neighbors", "--symbol", symbol, "--direction", "both"}, extra...)...), "matches")
					if len(matches) != 1 || len(list(matches[0], "incoming")) != want || len(list(matches[0], "outgoing")) != 0 || len(list(matches[0], "paths")) != 0 {
						t.Errorf("neighbors %s %v: %v", symbol, extra, matches)
					}
				}
			}
		},
		"risk": func(t *testing.T) {
			entries := list(run(t, "risk", "--base", "HEAD~1", "--head", "HEAD"), "entries")
			if len(entries) != 1 {
				t.Fatalf("risk entries: %v", entries)
			}
			entry := entries[0].(map[string]any)
			if entry["name"] != "Lone" || number(entry, "dependents_count") != 0 ||
				number(entry, "graph_evidence", "direct_callers") != 0 || number(entry, "graph_evidence", "callees") != 0 {
				t.Errorf("risk Lone: %v", entry)
			}
		},
		"cycles": func(t *testing.T) {
			// cycles builds its file graph from IMPORTS alone. Both reports
			// should stay acyclic even when functions call themselves.
			// The snapshot case checks the self-call edges and their marks.
			if cycles, ok := run(t, "cycles")["cycles"].([]any); !ok || len(cycles) != 0 {
				t.Fatalf("self-calls reported as cycles: %v", cycles)
			}
			components := list(run(t, "cycles", "--condensed"), "components")
			if len(components) == 0 {
				t.Fatal("missing condensed components")
			}
			for _, component := range components {
				if component.(map[string]any)["cyclic"] != false {
					t.Errorf("unexpected cyclic component: %v", component)
				}
			}
		},
		"path": func(t *testing.T) {
			if p := run(t, "path", "--from", "Use", "--to", "Fact"); p["found"] != true || number(p, "hops") != 1 {
				t.Errorf("path Use to Fact: %v", p)
			}
			// A miss is an answer with a non-zero exit.
			out, _ := runCLIInRepo(t, repo, "path", "--from", "Lone", "--to", "Fact", "--undirected", "--repo", repo, "--format", "json")
			var p map[string]any
			if err := json.Unmarshal([]byte(out), &p); err != nil || p["found"] != false {
				t.Errorf("path Lone to Fact: %v %s", err, out)
			}
		},
		"query": func(t *testing.T) {
			// Search ranks the self-calling function by its own text: it
			// comes first for its name, and its self-call adds no result.
			results := list(run(t, "query", "--query", "Lone", "--profile", "full"), "results")
			if len(results) == 0 || results[0].(map[string]any)["symbol_name"] != "Lone" {
				t.Fatalf("query Lone: %v", results)
			}
			seen := 0
			for _, r := range results {
				if r.(map[string]any)["symbol_name"] == "Lone" {
					seen++
				}
			}
			if seen != 1 {
				t.Errorf("query Lone listed it %d times: %v", seen, results)
			}
		},
		"explain": func(t *testing.T) {
			// A failure naming the self-calling function resolves it once.
			out := runHeadDriftCLI(t, repo, "./calc.go:12:9: undefined: Lone\n", "explain", "--repo", repo, "--format", "json", "--no-echo")
			var decoded map[string]any
			if err := json.Unmarshal([]byte(out), &decoded); err != nil {
				t.Fatalf("explain: %v\n%s", err, out)
			}
			symbols := list(decoded, "symbols")
			if len(symbols) != 1 {
				t.Fatalf("explain Lone: %v", symbols)
			}
			if s := symbols[0].(map[string]any); s["name"] != "Lone" || s["resolved"] != true {
				t.Errorf("explain Lone: %v", s)
			}
		},
		"context": func(t *testing.T) {
			cacheDir := t.TempDir()
			var out bytes.Buffer
			if err := runIndex(t.Context(), Options{Stdout: &out, Stderr: &out, Version: "test"}, []string{"--repo", repo, "--cache-dir", cacheDir, "--format", "json"}); err != nil {
				t.Fatalf("index: %v\n%s", err, out.String())
			}
			for _, task := range []string{"Lone", "Fact", "Tree"} {
				out.Reset()
				if err := runContext(t.Context(), Options{Stdout: &out, Stderr: &out, Version: "test"}, []string{"--repo", repo, "--cache-dir", cacheDir, "--task", task}); err != nil {
					t.Fatalf("context %s: %v\n%s", task, err, out.String())
				}
				var result struct {
					Relations []struct {
						FromID string `json:"from_id"`
						ToID   string `json:"to_id"`
					} `json:"relations"`
				}
				if err := json.Unmarshal(out.Bytes(), &result); err != nil {
					t.Fatalf("context %s: %v\n%s", task, err, out.String())
				}
				if len(result.Relations) == 0 || slices.ContainsFunc(result.Relations, func(r struct {
					FromID string `json:"from_id"`
					ToID   string `json:"to_id"`
				}) bool {
					return r.FromID == r.ToID
				}) {
					t.Errorf("context %s: %s", task, out.String())
				}
			}
		},
	}
	for name, check := range cases {
		t.Run(name, check)
	}
}

// A test that matches its unit by name and also calls it through an import
// keeps the naming pass's relation byte for byte: the import link adds no
// second row and changes no evidence.
func TestNameMatchedTestKeepsItsEvidence(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Test Link Test")
	git(t, repo, "config", "user.email", "test-link@example.invalid")
	write(t, repo, "calc.py", "def add(a, b):\n    return a + b\n")
	write(t, repo, "tests/test_calc.py", "from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n")
	contextAncestorCommit(t, repo, "base")
	out, err := runCLIInRepo(t, repo, "edges", "--repo", repo, "--relation", "TESTS", "--format", "ndjson", "--profile", "full")
	if err != nil {
		t.Fatal(err)
	}
	var rows []string
	for line := range strings.SplitSeq(out, "\n") {
		if strings.Contains(line, `"type":"TESTS"`) {
			rows = append(rows, line[strings.Index(line, `"to_id"`):])
		}
	}
	want := `:Python:calc.py:function:add","type":"TESTS","confidence":0.8,"reason":"test name maps to the unit under test by convention","relation_scope":"module","resolution":"import_resolved","target_kind":"symbol","evidence":[{"kind":"test_name","file_path":"tests/test_calc.py","start_line":4,"end_line":5,"detail":"add"}],"warning_codes":[],"provenance":"INFERRED"}`
	if len(rows) != 1 || !strings.HasSuffix(rows[0], want) {
		t.Fatalf("TESTS rows:\n%s", strings.Join(rows, "\n"))
	}
}
