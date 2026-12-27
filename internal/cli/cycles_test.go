package cli

import (
	"bytes"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/sem"
)

func cycleFixture(t *testing.T, name string) string {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("..", "corpus", "testdata", "cases", name+".fixture"))
	if err != nil {
		t.Fatal(err)
	}
	files, err := corpus.Parse(data)
	if err != nil {
		t.Fatal(err)
	}
	contents := map[string]string{}
	for _, f := range files {
		contents[f.Path] = string(f.Data)
	}
	return newRiskScopeRepo(t, contents)
}

func TestCyclesListsBothComponentsAndBreakableSites(t *testing.T) {
	repo := cycleFixture(t, "import-cycles")
	want := `Cycle 1
  ash.py -> birch.py
  birch.py -> ash.py [breakable: function, line 2]
Cycle 2
  cedar.py -> dune.py
  dune.py -> cedar.py [breakable: TYPE_CHECKING, line 3]
`
	if got := mustLookup(t, repo, "cycles"); got != want {
		t.Fatalf("cycles:\n%s\nwant:\n%s", got, want)
	}
	response := decodeLookup[cyclesResponse](t, mustLookup(t, repo, "cycles", "--format=json", "--head"))
	expected := []importComponent{
		{ID: 1, Files: []string{"ash.py", "birch.py"}, Cyclic: true, Edges: []cycleImport{
			{From: "ash.py", To: "birch.py"},
			{From: "birch.py", To: "ash.py", Breakable: true, Reason: "function", Line: 2},
		}},
		{ID: 2, Files: []string{"cedar.py", "dune.py"}, Cyclic: true, Edges: []cycleImport{
			{From: "cedar.py", To: "dune.py"},
			{From: "dune.py", To: "cedar.py", Breakable: true, Reason: "TYPE_CHECKING", Line: 3},
		}},
	}
	if !reflect.DeepEqual(response.Cycles, expected) || response.Components != nil || response.Links != nil {
		t.Fatalf("unexpected report: %+v", response)
	}
	if len(response.NextSteps) != 1 || !slices.Equal(response.NextSteps[0].Args, []string{"cycles", "--condensed", "--head"}) {
		t.Fatalf("committed next step: %+v", response.NextSteps)
	}
	write(t, repo, "birch.py", "def load():\n    return 1\n")
	if got := mustLookup(t, repo, "cycles"); strings.Contains(got, "ash.py") || !strings.Contains(got, "cedar.py -> dune.py") {
		t.Fatalf("working tree: %s", got)
	}
	if got := mustLookup(t, repo, "cycles", "--head"); !strings.HasPrefix(got, want) || !strings.Contains(got, "W_HEAD_WORKTREE_DIFFERS: birch.py") {
		t.Fatalf("committed tree: %s", got)
	}
}

func TestCyclesCondensedCountsDistinctFilePairs(t *testing.T) {
	repo := cycleFixture(t, "import-cycles")
	want := `Component 1 [cyclic]
  ash.py
  birch.py
Component 2 [cyclic]
  cedar.py
  dune.py
1 -> 2  [single edge] ash.py -> cedar.py
`
	if got := mustLookup(t, repo, "cycles", "--condensed"); got != want {
		t.Fatalf("condensed:\n%s\nwant:\n%s", got, want)
	}
	read := func() cyclesResponse {
		return decodeLookup[cyclesResponse](t, mustLookup(t, repo, "cycles", "--condensed", "--json"))
	}
	result := read()
	if len(result.NextSteps) != 1 || !slices.Equal(result.NextSteps[0].Args, []string{"cycles"}) {
		t.Fatalf("working tree next step: %+v", result.NextSteps)
	}
	if result.Cycles != nil || len(result.Components) != 2 || len(result.Links) != 1 || result.Links[0].Single == nil ||
		*result.Links[0].Single != (cycleImport{From: "ash.py", To: "cedar.py"}) || result.Links[0].Count != 1 {
		t.Fatalf("single link: %+v", result)
	}
	write(t, repo, "ash.py", "import birch\nimport cedar\nimport cedar as again\nimport dune\n")
	result = read()
	if len(result.Links) != 1 || result.Links[0] != (componentLink{From: 1, To: 2, Count: 2}) {
		t.Fatalf("parallel links: %+v", result)
	}
	if got := mustLookup(t, repo, "cycles", "--condensed"); !strings.Contains(got, "1 -> 2  2 edges") || strings.Contains(got, "single edge") {
		t.Fatalf("multiple links: %s", got)
	}
}

func TestCyclesAcyclicSucceeds(t *testing.T) {
	repo := cycleFixture(t, "import-acyclic")
	if got, code := runLookup(t, repo, "cycles"); code != 0 || got != "No import cycles recorded.\n" {
		t.Fatalf("cycles exit %d: %q", code, got)
	}
	got := decodeLookup[cyclesResponse](t, mustLookup(t, repo, "cycles", "--json"))
	if got.Cycles == nil || len(got.Cycles) != 0 || len(got.PartialFailures) != 0 {
		t.Fatalf("acyclic: %+v", got)
	}
	got = decodeLookup[cyclesResponse](t, mustLookup(t, repo, "cycles", "--condensed", "--json"))
	if len(got.Components) != 2 || got.Components[0].Cyclic || got.Components[1].Cyclic || len(got.Links) != 1 ||
		got.Links[0].From != 2 || got.Links[0].To != 1 {
		t.Fatalf("condensed acyclic: %+v", got)
	}
}

func TestCyclesRequiresRealImportSites(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"left.py":   "import right\n",
		"right.py":  "\"\"\"\nimport left\n\"\"\"\n",
		"start.js":  "import './end.js';\n",
		"helper.js": "export const n = 1;\n",
		"end.js":    "function ask(obj) { return obj.require('./start.js'); }\n",
	})
	if got := mustLookup(t, repo, "cycles"); got != "No import cycles recorded.\n" {
		t.Fatalf("lookalikes formed cycles: %s", got)
	}
	write(t, repo, "right.py", "def load(): import left\n")
	write(t, repo, "end.js", "import './helper.js'; import './start.js';\nconst load = () => import('./start.js');\n")
	got := decodeLookup[cyclesResponse](t, mustLookup(t, repo, "cycles", "--json"))
	if len(got.Cycles) != 2 || len(got.Cycles[0].Edges) != 2 || len(got.Cycles[1].Edges) != 2 ||
		got.Cycles[0].Edges[0] != (cycleImport{From: "end.js", To: "start.js"}) ||
		got.Cycles[1].Edges[1] != (cycleImport{From: "right.py", To: "left.py", Breakable: true, Reason: "function", Line: 1}) {
		t.Fatalf("same-line imports: %+v", got)
	}
}

func TestCyclesPreservesOverlappingLoopsAndRejectsNonImports(t *testing.T) {
	// Deliberately unsorted. The two loops share b. A file and one of
	// its functions import the same target, so the eager edge wins.
	snapshot := sem.ProviderSnapshot{
		Files:   []sem.FileRecord{{ID: "c", Path: "c"}, {ID: "a", Path: "a"}, {ID: "isolated", Path: "isolated"}, {ID: "b", Path: "b"}, {ID: "self", Path: "self"}},
		Symbols: []sem.SymbolRecord{{ID: "f", FilePath: "a", Kind: "function"}, {ID: "method", FilePath: "b", Kind: "method"}},
		Relations: []sem.RelationRecord{
			{Type: "IMPORTS", FromID: "f", ToID: "b"},
			{Type: "IMPORTS", FromID: "b", ToID: "c"},
			{Type: "IMPORTS", FromID: "a", ToID: "b"},
			{Type: "IMPORTS", FromID: "c", ToID: "method"},
			{Type: "IMPORTS", FromID: "method", ToID: "a"},
			{Type: "IMPORTS", FromID: "a", ToID: "external"},
			{Type: "IMPORTS", FromID: "external", ToID: "a"},
			{Type: "CALLS", FromID: "isolated", ToID: "isolated"},
			{Type: "IMPORTS", FromID: "self", ToID: "self"},
		},
	}
	got := buildCycles(snapshot, false)
	if len(got.Cycles) != 2 || !slices.Equal(got.Cycles[0].Files, []string{"a", "b", "c"}) ||
		!slices.Equal(got.Cycles[0].Edges, []cycleImport{
			{From: "a", To: "b"}, {From: "b", To: "a", Breakable: true, Reason: "function"},
			{From: "b", To: "c"}, {From: "c", To: "b"},
		}) || !slices.Equal(got.Cycles[1].Edges, []cycleImport{{From: "self", To: "self"}}) {
		t.Fatalf("cycles: %+v", got)
	}
	slices.Reverse(snapshot.Relations)
	slices.Reverse(snapshot.Files)
	if again := buildCycles(snapshot, false); !reflect.DeepEqual(got, again) {
		t.Fatalf("input order changed the answer: %+v", again)
	}
	view := buildCycles(snapshot, true)
	if len(view.Components) != 3 || !slices.Equal(view.Components[1].Files, []string{"isolated"}) || view.Components[1].Cyclic || len(view.Links) != 0 {
		t.Fatalf("condensed: %+v", view)
	}
}

func TestCyclesInputAndOutputChecks(t *testing.T) {
	for _, args := range [][]string{
		{"--format", "ndjson"}, {"--profile", "syntax-only"}, {"--profile", "fast"}, {"--limit", "2"}, {"--bogus"}, {"--repo", "a", "--repo", "b"},
		{"--from", "ui"}, {"--forbid-import", "storage"}, {"--from", "ui", "--forbid-import", "storage"},
	} {
		if err := Run(t.Context(), Options{}, append([]string{"cycles"}, args...)); err == nil {
			t.Errorf("accepted %v", args)
		}
	}
	snapshot := sem.ProviderSnapshot{}
	snapshot.Header.PartialFailures = []sem.PartialFailure{{Code: "E_PARSE_ERROR", FilePath: "missing.py"}}
	response := buildCycles(snapshot, false)
	var out bytes.Buffer
	if err := writeCyclesText(&out, response); err != nil || !strings.Contains(out.String(), "E_PARSE_ERROR missing.py") {
		t.Fatalf("partial output: %q %v", out.String(), err)
	}
	t.Setenv("ENTIRE_GRAPH_MAX_FILES", "1")
	repo := cycleFixture(t, "import-cycles")
	for _, format := range []string{"text", "json"} {
		if got := mustLookup(t, repo, "cycles", "--format", format); !strings.Contains(got, "W_FILE_LIMIT") {
			t.Fatalf("%s omitted the inventory warning: %s", format, got)
		}
	}
}
