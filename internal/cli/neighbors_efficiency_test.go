package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestNeighborsJSONReportsIndexCacheTelemetry(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	write(t, repo, "calls.go", "package calls\n\nfunc Alpha() { Beta() }\nfunc Beta() {}\n")
	git(t, repo, "add", "calls.go")
	git(t, repo, "commit", "-m", "fixture")

	cacheDir := t.TempDir()
	run := func() (neighborResponse, string) {
		t.Helper()
		var out bytes.Buffer
		err := Run(t.Context(), Options{
			Version: "0.1.0",
			Env:     EntireEnv{RepoRoot: repo},
			Stdout:  &out,
		}, []string{
			"neighbors", "--repo", repo, "--symbol", "Beta", "--head",
			"--cache-dir", cacheDir, "--format", "json",
		})
		if err != nil {
			t.Fatal(err)
		}
		var response neighborResponse
		if err := json.Unmarshal(out.Bytes(), &response); err != nil {
			t.Fatal(err)
		}
		return response, out.String()
	}

	first, firstJSON := run()
	if first.IndexCacheHit {
		t.Fatal("first neighbors query unexpectedly hit the index cache")
	}
	if !strings.Contains(firstJSON, `"index_cache_hit":false`) ||
		!strings.Contains(firstJSON, `"index_latency_ms":`) ||
		!strings.Contains(firstJSON, `"query_latency_ms":`) ||
		!strings.Contains(firstJSON, `"total_latency_ms":`) {
		t.Fatalf("neighbors JSON omitted index telemetry:\n%s", firstJSON)
	}
	if first.TotalLatencyMS < first.IndexLatencyMS || first.TotalLatencyMS < first.QueryLatencyMS {
		t.Fatalf("neighbors telemetry phases are inconsistent: %#v", first)
	}

	second, secondJSON := run()
	if !second.IndexCacheHit {
		t.Fatalf("second neighbors query missed the index cache:\n%s", secondJSON)
	}
}

func TestAgentNeighborsLabelsIndexQueryAndTotalLatency(t *testing.T) {
	var out bytes.Buffer
	if err := writeAgentNeighbors(&out, neighborResponse{
		Query:          "Missing",
		IndexCacheHit:  true,
		IndexLatencyMS: 7,
		QueryLatencyMS: 2,
		TotalLatencyMS: 9,
		Matches:        []neighborFocus{},
	}); err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(out.String(), "Index: cache-hit (7ms) | Query: 2ms | Total: 9ms\n") {
		t.Fatalf("neighbors agent telemetry conflated latency phases:\n%s", out.String())
	}
}

func TestNeighborsLimitBoundsAmbiguousFocusMatchesDeterministically(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus-c", Name: "Target", QualifiedName: "Target", FilePath: "c.go", StartLine: 1},
			{ID: "callee", Name: "Callee", QualifiedName: "Callee", FilePath: "callee.go", StartLine: 1},
			{ID: "focus-a-late", Name: "Target", QualifiedName: "Target", FilePath: "a.go", StartLine: 20},
			{ID: "focus-a-early", Name: "Target", QualifiedName: "Target", FilePath: "a.go", StartLine: 5},
		},
		Relations: []sem.RelationRecord{
			{FromID: "focus-c", ToID: "callee", Type: "CALLS"},
			{FromID: "focus-a-late", ToID: "callee", Type: "CALLS"},
			{FromID: "focus-a-early", ToID: "callee", Type: "CALLS"},
		},
	}
	response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
		Symbol: "Target", Relation: "CALLS", Direction: "both", Depth: 1, Limit: 2,
	})
	if !response.Truncated || !response.FocusMatchesTruncated || response.FocusMatchesTotal != 3 {
		t.Fatalf("ambiguous focus truncation metadata = %#v", response)
	}
	if !response.DisambiguationRequired {
		t.Fatalf("ambiguous focus did not require disambiguation: %#v", response)
	}
	if len(response.Matches) != 2 ||
		response.Matches[0].Symbol.ID != "focus-a-early" ||
		response.Matches[1].Symbol.ID != "focus-a-late" {
		t.Fatalf("bounded focus order = %#v", response.Matches)
	}
	for _, match := range response.Matches {
		if len(match.Incoming) != 0 || len(match.Outgoing) != 0 || len(match.Paths) != 0 {
			t.Fatalf("ambiguous definition %q expanded an unbounded adjacency: %#v", match.Symbol.ID, match)
		}
	}

	var out bytes.Buffer
	if err := writeAgentNeighbors(&out, response); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), `"Target" matches 3 definitions`) ||
		// The listing prints the MINIMAL selector per definition rather than each full stable
		// ID: an ID is `repoKey:language:path:kind:qualifiedName`, so printing one repeats the
		// path and name the same line already shows. IDs remain accepted as INPUT — see
		// TestNeighborsExactSymbolIDDisambiguatesSameFileOverloads below.
		!strings.Contains(out.String(), "--symbol Target --file a.go --line 5") ||
		// And it must never TELL THE CALLER TO RE-RUN. Ambiguity is an answer, not an error:
		// re-running by hand cost $2.22 of pre-edit operations on lombok-3486.
		strings.Contains(out.String(), "rerun with the selector") ||
		strings.Contains(out.String(), "c.go:1") || strings.Contains(out.String(), "Callers:") {
		t.Fatalf("agent ambiguity output was not deterministically bounded:\n%s", out.String())
	}
}

func TestNeighborsExactSymbolIDDisambiguatesSameFileOverloads(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "process-string", Name: "Process", QualifiedName: "Service.Process", FilePath: "service.go", StartLine: 10},
			{ID: "process-int", Name: "Process", QualifiedName: "Service.Process", FilePath: "service.go", StartLine: 20},
			{ID: "string-callee", Name: "HandleString", QualifiedName: "HandleString", FilePath: "service.go", StartLine: 30},
			{ID: "int-callee", Name: "HandleInt", QualifiedName: "HandleInt", FilePath: "service.go", StartLine: 40},
		},
		Relations: []sem.RelationRecord{
			{FromID: "process-string", ToID: "string-callee", Type: "CALLS"},
			{FromID: "process-int", ToID: "int-callee", Type: "CALLS"},
		},
	}

	for _, test := range []struct {
		id     string
		callee string
	}{
		{id: "process-string", callee: "string-callee"},
		{id: "process-int", callee: "int-callee"},
	} {
		t.Run(test.id, func(t *testing.T) {
			response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
				Symbol: test.id, Relation: "CALLS", Direction: "out", Depth: 1, Limit: 20,
			})
			if response.DisambiguationRequired || response.FocusMatchesTotal != 1 || len(response.Matches) != 1 {
				t.Fatalf("ID lookup did not select exactly one overload: %#v", response)
			}
			match := response.Matches[0]
			if match.Symbol.ID != test.id || len(match.Outgoing) != 1 || match.Outgoing[0].Endpoint.ID != test.callee {
				t.Fatalf("ID lookup adjacency = %#v, want focus %q -> %q", match, test.id, test.callee)
			}
		})
	}
	// The ID already encodes the defining file, so a stale or mismatched
	// --file must not turn a valid ID lookup into an empty result.
	for _, staleFile := range []string{"other.go", "./service.go", `sub\service.go`, "/somewhere/else/service.go"} {
		mismatchedFile := buildNeighborResponseOnDisk(snapshot, neighborFlags{
			Symbol: "process-string", File: staleFile, Relation: "CALLS", Direction: "out", Depth: 1, Limit: 20,
		})
		if mismatchedFile.FocusMatchesTotal != 1 || len(mismatchedFile.Matches) != 1 ||
			mismatchedFile.Matches[0].Symbol.ID != "process-string" {
			t.Fatalf("--file %q suppressed the exact ID lookup: %#v", staleFile, mismatchedFile)
		}
	}

	ambiguous := buildNeighborResponseOnDisk(snapshot, neighborFlags{
		Symbol: "Service.Process", Relation: "CALLS", Direction: "out", Depth: 1, Limit: 20,
	})
	var out bytes.Buffer
	if err := writeAgentNeighbors(&out, ambiguous); err != nil {
		t.Fatal(err)
	}
	// The listing prints the MINIMAL selector that separates each definition, not each full
	// stable ID: an ID is `repoKey:language:path:kind:qualifiedName`, so printing one repeats the
	// path and the name the same line already carries. Here the two overloads share a file and a
	// qualified name and differ only in line, so `--line` is what the listing must add.
	for _, expected := range []string{
		"--symbol Service.Process --file service.go --line 10",
		"--symbol Service.Process --file service.go --line 20",
	} {
		if !strings.Contains(out.String(), expected) {
			t.Fatalf("ambiguity output omitted selector %q:\n%s", expected, out.String())
		}
	}
	// Every selector printed must actually resolve to exactly the definition it sits beside —
	// a remedy the tool prints and then cannot honour is worse than no remedy.
	for _, selector := range []struct {
		line int
		want string
	}{{line: 10, want: "process-string"}, {line: 20, want: "process-int"}} {
		resolved := buildNeighborResponseOnDisk(snapshot, neighborFlags{
			Symbol: "Service.Process", File: "service.go", Line: selector.line,
			Relation: "CALLS", Direction: "out", Depth: 1, Limit: 20,
		})
		if resolved.DisambiguationRequired || len(resolved.Matches) != 1 ||
			resolved.Matches[0].Symbol.ID != selector.want {
			t.Fatalf("printed selector --line %d did not resolve to %q: %#v",
				selector.line, selector.want, resolved)
		}
	}
}

func TestNeighborsFileFilterNormalizesPathSpellings(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Header: sem.SnapshotHeader{RepoRoot: "/repo/root"},
		Symbols: []sem.SymbolRecord{
			{ID: "focus-one", Name: "Target", QualifiedName: "Target", FilePath: "src/one.py", StartLine: 1},
			{ID: "focus-two", Name: "Target", QualifiedName: "Target", FilePath: "src/two.py", StartLine: 1},
		},
	}
	for _, file := range []string{
		"src/one.py", "./src/one.py", "src//one.py", `src\one.py`, "/repo/root/src/one.py",
	} {
		response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
			Symbol: "Target", File: file, Relation: "CALLS", Direction: "both", Depth: 1, Limit: 20,
		})
		if response.DisambiguationRequired || len(response.Matches) != 1 ||
			response.Matches[0].Symbol.ID != "focus-one" {
			t.Fatalf("--file %q did not select the src/one.py definition: %#v", file, response)
		}
	}
}

func TestNeighborsHighDegreeFocusKeepsOnlyDeterministicTopLimit(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Focus", QualifiedName: "Focus", FilePath: "focus.go", StartLine: 1},
			{ID: "caller-z", Name: "Zulu", QualifiedName: "Zulu", FilePath: "z.go", StartLine: 1},
			{ID: "caller-a", Name: "Alpha", QualifiedName: "Alpha", FilePath: "a.go", StartLine: 1},
			{ID: "caller-m", Name: "Mike", QualifiedName: "Mike", FilePath: "m.go", StartLine: 1},
			{ID: "caller-b", Name: "Bravo", QualifiedName: "Bravo", FilePath: "b.go", StartLine: 1},
			{ID: "caller-y", Name: "Yankee", QualifiedName: "Yankee", FilePath: "y.go", StartLine: 1},
		},
		Relations: []sem.RelationRecord{
			{FromID: "caller-z", ToID: "focus", Type: "CALLS"},
			{FromID: "caller-y", ToID: "focus", Type: "CALLS"},
			{FromID: "caller-m", ToID: "focus", Type: "CALLS"},
			{FromID: "caller-b", ToID: "focus", Type: "CALLS"},
			{FromID: "caller-a", ToID: "focus", Type: "CALLS"},
		},
	}
	response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
		Symbol: "Focus", Relation: "CALLS", Direction: "in", Depth: 1, Limit: 2,
	})
	if !response.Truncated || !response.endpointTruncated || len(response.Matches) != 1 {
		t.Fatalf("high-degree truncation metadata = %#v", response)
	}
	incoming := response.Matches[0].Incoming
	if len(incoming) != 2 || incoming[0].Endpoint.ID != "caller-a" || incoming[1].Endpoint.ID != "caller-b" {
		t.Fatalf("bounded deterministic incoming = %#v", incoming)
	}
}

func TestNeighborsHighDegreeRankingKeepsProductionCallerAheadOfTwentyTests(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Focus", QualifiedName: "Focus", FilePath: "src/focus.go", StartLine: 1},
			{ID: "production", Name: "ZuluProduction", QualifiedName: "ZuluProduction", FilePath: "src/production.go", StartLine: 9},
		},
		Relations: []sem.RelationRecord{{
			FromID: "production", ToID: "focus", Type: "CALLS", Resolution: "import_resolved", Confidence: 0.7,
		}},
	}
	for index := 0; index < 20; index++ {
		id := fmt.Sprintf("test-%02d", index)
		snapshot.Symbols = append(snapshot.Symbols, sem.SymbolRecord{
			ID: id, Name: fmt.Sprintf("Alpha%02d", index), QualifiedName: fmt.Sprintf("Alpha%02d", index),
			FilePath: fmt.Sprintf("tests/caller_%02d_test.go", index), StartLine: 1,
		})
		snapshot.Relations = append(snapshot.Relations, sem.RelationRecord{
			FromID: id, ToID: "focus", Type: "CALLS", Resolution: "exact", Confidence: 1,
		})
	}

	response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
		Symbol: "Focus", Relation: "CALLS", Direction: "in", Depth: 1, Limit: 1,
	})
	if len(response.Matches) != 1 || len(response.Matches[0].Incoming) != 1 ||
		response.Matches[0].Incoming[0].Endpoint.ID != "production" {
		t.Fatalf("production caller was crowded out by test callers: %#v", response.Matches)
	}
}

func TestNeighborRankingPrefersResolutionConfidenceThenPath(t *testing.T) {
	edge := func(id, path, resolution string, confidence float64) neighborEdge {
		return neighborEdge{
			Endpoint:   neighborEndpoint{ID: id, Name: id, QualifiedName: id, FilePath: path, StartLine: 1},
			Resolution: resolution, Confidence: confidence,
		}
	}
	edges := []neighborEdge{
		edge("weak-high", "src/a.go", "name_only", 1),
		edge("import-low", "src/z.go", "import_resolved", 0.7),
		edge("exact-low", "src/z.go", "exact", 0.6),
		edge("exact-high-z", "src/z.go", "exact", 0.9),
		edge("exact-high-a", "src/a.go", "exact", 0.9),
	}
	sortNeighborEdges(edges)
	want := []string{"exact-high-a", "exact-high-z", "exact-low", "import-low", "weak-high"}
	for index, id := range want {
		if edges[index].Endpoint.ID != id {
			t.Fatalf("rank %d = %q, want %q: %#v", index, edges[index].Endpoint.ID, id, edges)
		}
	}
}

func TestNeighborsExposeProviderPartialFailuresAndCompleteness(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "good.py", "def target():\n    helper()\n\ndef helper():\n    return True\n")
	write(t, repo, "broken.py", "def broken(:\n    return False\n")
	write(t, repo, "unsupported.for", "subroutine unsupported\nend subroutine unsupported\n")

	var encoded bytes.Buffer
	if err := Run(t.Context(), Options{
		Version: "0.1.0",
		Env:     EntireEnv{RepoRoot: repo},
		Stdout:  &encoded,
	}, []string{
		"neighbors", "--repo", repo, "--symbol", "target", "--format", "json", "--no-cache",
	}); err != nil {
		t.Fatal(err)
	}
	var response neighborResponse
	if err := json.Unmarshal(encoded.Bytes(), &response); err != nil {
		t.Fatal(err)
	}
	failures := make(map[string]string, len(response.PartialFailures))
	for _, failure := range response.PartialFailures {
		failures[failure.Code] = failure.FilePath
	}
	if failures["E_PARSE_ERROR"] != "broken.py" ||
		failures["E_UNSUPPORTED_LANGUAGE"] != "unsupported.for" {
		t.Fatalf("neighbors partial failures = %#v", response.PartialFailures)
	}
	if response.Stats.PartialFailures != len(response.PartialFailures) ||
		response.Stats.CompletenessLevel == "" || response.Stats.CompletenessLevel == "ok" {
		t.Fatalf("neighbors completeness stats = %#v", response.Stats)
	}
	if _, ok := response.Completeness.Languages["Python"]; !ok {
		t.Fatalf("neighbors completeness breakdown = %#v", response.Completeness)
	}
	if !strings.Contains(encoded.String(), `"partial_failures":[`) ||
		!strings.Contains(encoded.String(), `"completeness":{`) {
		t.Fatalf("neighbors JSON omitted machine-readable completeness:\n%s", encoded.String())
	}

	var agent bytes.Buffer
	if err := writeAgentNeighbors(&agent, response); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(agent.String(), "Completeness: ") ||
		!strings.Contains(agent.String(), "E_PARSE_ERROR: broken.py") ||
		!strings.Contains(agent.String(), "E_UNSUPPORTED_LANGUAGE: unsupported.for") {
		t.Fatalf("neighbors agent output hid partial coverage:\n%s", agent.String())
	}
}

func TestNeighborsScopeFiltersExternalAndTestEndpoints(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Focus", QualifiedName: "Focus", FilePath: "src/focus.ts", StartLine: 10},
			{ID: "caller", Name: "Caller", QualifiedName: "Caller", FilePath: "src/caller.ts", StartLine: 3},
			{ID: "test-caller", Name: "TestCaller", QualifiedName: "TestCaller", FilePath: "tests/focus.test.ts", StartLine: 4},
			{ID: "callee", Name: "Callee", QualifiedName: "Callee", FilePath: "src/callee.ts", StartLine: 5},
			{ID: "test-callee", Name: "TestCallee", QualifiedName: "TestCallee", FilePath: "src/callee_test.go", StartLine: 6},
			{ID: "constructor", Name: "Result", QualifiedName: "Result", Kind: "class", FilePath: "src/result.ts", StartLine: 1},
		},
		Externals: []sem.ExternalRecord{
			{ID: "external", Kind: "external_symbol", Value: "vendor.External", External: true},
		},
		Relations: []sem.RelationRecord{
			{FromID: "caller", ToID: "focus", Type: "CALLS"},
			{FromID: "test-caller", ToID: "focus", Type: "CALLS"},
			{FromID: "external", ToID: "focus", Type: "CALLS"},
			{FromID: "focus", ToID: "callee", Type: "CALLS"},
			{FromID: "focus", ToID: "test-callee", Type: "CALLS"},
			{FromID: "focus", ToID: "external", Type: "CALLS"},
			{FromID: "focus", ToID: "constructor", Type: "CONSTRUCTS"},
		},
	}
	response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
		Symbol: "Focus", Relation: "CALLS", Direction: "both", Depth: 2, Limit: 20,
		InternalOnly: true, ExcludeTests: true,
	})
	if len(response.Matches) != 1 {
		t.Fatalf("matches = %d, want 1", len(response.Matches))
	}
	match := response.Matches[0]
	if len(match.Incoming) != 1 || match.Incoming[0].Endpoint.ID != "caller" {
		t.Fatalf("filtered incoming = %#v", match.Incoming)
	}
	if len(match.Outgoing) != 2 ||
		match.Outgoing[0].Endpoint.ID != "callee" ||
		match.Outgoing[1].Endpoint.ID != "constructor" ||
		match.Outgoing[1].Relation != "CONSTRUCTS" {
		t.Fatalf("filtered outgoing = %#v", match.Outgoing)
	}
	if len(match.Paths) != 2 {
		t.Fatalf("filtered paths = %#v, want caller x focus x two production callees", match.Paths)
	}
}

func TestNeighborsExcludeTestsPreservesFocusInTestFile(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Focus", QualifiedName: "Focus", FilePath: "tests/focus_test.py", StartLine: 2},
			{ID: "caller", Name: "Caller", QualifiedName: "Caller", FilePath: "src/caller.py", StartLine: 3},
		},
		Relations: []sem.RelationRecord{{FromID: "caller", ToID: "focus", Type: "CALLS"}},
	}
	response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
		Symbol: "Focus", Relation: "CALLS", Direction: "both", Depth: 1, Limit: 20,
		ExcludeTests: true,
	})
	if len(response.Matches) != 1 || response.Matches[0].Symbol.ID != "focus" ||
		len(response.Matches[0].Incoming) != 1 {
		t.Fatalf("test-file focus or production edge was removed: %#v", response.Matches)
	}
}

func TestConventionalTestPath(t *testing.T) {
	for _, path := range []string{
		"tests/unit/foo.go", "src/__tests__/foo.ts", "pkg/testdata/input.go",
		"pkg/foo_test.go", "src/foo.test.ts", "src/foo.spec.jsx",
		"src/test_foo.py", "src/foo_test.py", "spec/foo_spec.rb", "src/FooTest.java",
		"src/helpers_tests.rs", "src/parser_test.rs", "src/tests.rs",
	} {
		if !isConventionalTestPath(path) {
			t.Errorf("isConventionalTestPath(%q) = false, want true", path)
		}
	}
	for _, path := range []string{
		"src/contest.go", "src/latest.py", "src/testing/helpers.go", "src/specification.ts",
		"src/contest.rs", "src/latests.rs",
	} {
		if isConventionalTestPath(path) {
			t.Errorf("isConventionalTestPath(%q) = true, want false", path)
		}
	}
}

func TestAgentNeighborsCompactsCartesianPathsIntoExactFamily(t *testing.T) {
	endpoint := func(id, path string, line int) neighborEndpoint {
		return neighborEndpoint{ID: id, Name: id, QualifiedName: id, FilePath: path, StartLine: line}
	}
	focus := endpoint("Focus", "focus.go", 10)
	callerA := endpoint("CallerA", "a.go", 1)
	callerB := endpoint("CallerB", "b.go", 2)
	calleeA := endpoint("CalleeA", "c.go", 3)
	calleeB := endpoint("CalleeB", "d.go", 4)
	match := neighborFocus{
		Symbol: focus,
		Incoming: []neighborEdge{
			{Direction: "in", Relation: "CALLS", Endpoint: callerA},
			{Direction: "in", Relation: "CALLS", Endpoint: callerB},
		},
		Outgoing: []neighborEdge{
			{Direction: "out", Relation: "CALLS", Endpoint: calleeA},
			{Direction: "out", Relation: "CALLS", Endpoint: calleeB},
		},
	}
	for _, caller := range []neighborEndpoint{callerA, callerB} {
		for _, callee := range []neighborEndpoint{calleeA, calleeB} {
			match.Paths = append(match.Paths, neighborPath{Caller: caller, Focus: focus, Callee: callee})
		}
	}

	var out bytes.Buffer
	if err := writeAgentNeighbors(&out, neighborResponse{
		Query: "Focus", Matches: []neighborFocus{match}, Truncated: true,
	}); err != nil {
		t.Fatal(err)
	}
	text := out.String()
	if !strings.Contains(text, "Index: cache-") {
		t.Fatalf("agent output omitted auditable cache state:\n%s", text)
	}
	if !strings.Contains(text, "2 callers × 1 focus × 2 callees = 4 paths") ||
		!strings.Contains(text, "{CallerA; CallerB} -> Focus -> {CalleeA; CalleeB} (locations above)") {
		t.Fatalf("agent output omitted exact compact path family:\n%s", text)
	}
	for _, endpoint := range []string{"CallerA (a.go:1)", "CallerB (b.go:2)", "CalleeA (c.go:3)", "CalleeB (d.go:4)"} {
		if strings.Count(text, endpoint) != 1 {
			t.Fatalf("agent output repeated depth-2 endpoint %q:\n%s", endpoint, text)
		}
	}
	if strings.Contains(text, "truncated") {
		t.Fatalf("agent output treated JSON-only path expansion as truncated:\n%s", text)
	}
}

func TestAgentNeighborsExactByteCapPreservesCoverageAndTruncationMarkers(t *testing.T) {
	response := neighborResponse{
		Query:           "Focus",
		Stats:           sem.ProviderStats{Files: 5, ParsedFiles: 4, CompletenessLevel: "degraded"},
		Warnings:        []sem.ProviderWarning{{Code: "W_DIRTY", FilePath: "src/focus.go"}},
		PartialFailures: []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "broken.go"}},
		Matches: []neighborFocus{{
			Symbol: neighborEndpoint{ID: "focus", Name: "Focus", FilePath: "src/focus.go", StartLine: 10},
		}},
	}
	for index := 0; index < 20; index++ {
		response.Matches[0].Incoming = append(response.Matches[0].Incoming, neighborEdge{
			Direction: "in", Relation: "CALLS", Resolution: "exact",
			Endpoint: neighborEndpoint{ID: fmt.Sprintf("caller-%d", index), Name: fmt.Sprintf("Caller%d", index), FilePath: fmt.Sprintf("src/caller_%d.go", index), StartLine: index + 1},
		})
	}

	const capBytes = 180
	var out bytes.Buffer
	if err := writeAgentNeighborsBounded(&out, response, capBytes); err != nil {
		t.Fatal(err)
	}
	if out.Len() > capBytes {
		t.Fatalf("agent output used %d bytes, cap %d:\n%s", out.Len(), capBytes, out.String())
	}
	// The coverage verdict is now scoped, so the compact banner reports the
	// query's own failed/total plus one count for what cannot affect it.
	for _, want := range []string{"!output-truncated/coverage", "Focus: Focus (src/focus.go:10)", "C:degraded 1/5 W1 F0-other", "W W_DIRTY", "F E_PARSE_ERROR"} {
		if !strings.Contains(out.String(), want) {
			t.Fatalf("bounded agent output omitted %q:\n%s", want, out.String())
		}
	}
	for _, tinyCap := range []int{1, 8, 20} {
		var tiny bytes.Buffer
		if err := writeAgentNeighborsBounded(&tiny, response, tinyCap); err != nil {
			t.Fatal(err)
		}
		if tiny.Len() > tinyCap || !strings.HasPrefix(tiny.String(), "!") {
			t.Fatalf("tiny output failed exact cap/marker at %d bytes: %q", tinyCap, tiny.String())
		}
	}
}

func TestNeighborMaxContextBytesZeroMeansUnbounded(t *testing.T) {
	flags, err := parseNeighborFlags([]string{"--symbol", "Focus", "--max-context-bytes", "0"})
	if err != nil {
		t.Fatalf("zero max context bytes was rejected: %v", err)
	}
	if flags.MaxContextBytes != 0 {
		t.Fatalf("max context bytes = %d, want 0 (unbounded)", flags.MaxContextBytes)
	}
	if _, err := parseNeighborFlags([]string{"--symbol", "Focus", "--max-context-bytes", "-1"}); err == nil ||
		!strings.Contains(err.Error(), "non-negative") {
		t.Fatalf("negative max context bytes error = %v", err)
	}
	flags, err = parseNeighborFlags([]string{"--symbol", "Focus"})
	if err != nil {
		t.Fatal(err)
	}
	if flags.MaxContextBytes != defaultNeighborContextBytes {
		t.Fatalf("default max context bytes = %d, want %d", flags.MaxContextBytes, defaultNeighborContextBytes)
	}

	// A zero budget must emit the full agent output rather than the compact
	// truncated form, mirroring `graph search` unbounded semantics.
	response := neighborResponse{
		Query: "Focus",
		Matches: []neighborFocus{{
			Symbol: neighborEndpoint{ID: "focus", Name: "Focus", FilePath: "src/focus.go", StartLine: 10},
		}},
	}
	for index := 0; index < 50; index++ {
		response.Matches[0].Incoming = append(response.Matches[0].Incoming, neighborEdge{
			Direction: "in", Relation: "CALLS", Resolution: "exact",
			Endpoint: neighborEndpoint{ID: fmt.Sprintf("caller-%d", index), Name: fmt.Sprintf("Caller%d", index), FilePath: fmt.Sprintf("src/caller_%d.go", index), StartLine: index + 1},
		})
	}
	var unbounded, full bytes.Buffer
	if err := writeAgentNeighborsBounded(&unbounded, response, 0); err != nil {
		t.Fatal(err)
	}
	if err := writeAgentNeighbors(&full, response); err != nil {
		t.Fatal(err)
	}
	if unbounded.String() != full.String() || strings.Contains(unbounded.String(), "!output-truncated") {
		t.Fatalf("zero budget did not behave as unbounded:\n%s", unbounded.String())
	}
}
