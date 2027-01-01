package cli

import (
	"bytes"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestAppendRelationFilter(t *testing.T) {
	for _, tc := range []struct {
		name  string
		start []string
		raw   string
		want  []string
		err   string
	}{
		{name: "one type", raw: "CALLS", want: []string{"CALLS"}},
		{name: "lower case and spaces", raw: " calls , Imports ", want: []string{"CALLS", "IMPORTS"}},
		{name: "duplicate dropped", raw: "CALLS,calls,IMPORTS", want: []string{"CALLS", "IMPORTS"}},
		{name: "empty parts skipped", raw: "CALLS,,IMPORTS,", want: []string{"CALLS", "IMPORTS"}},
		{name: "repeated flag adds", start: []string{"CALLS"}, raw: "IMPORTS,CALLS", want: []string{"CALLS", "IMPORTS"}},
		{name: "namespaced type in any case", raw: "x-entire:references", want: []string{"X-ENTIRE:REFERENCES"}},
		{name: "unknown type", raw: "BOGUS", err: `unknown relation type "BOGUS"`},
		{name: "unknown type in a list", raw: "CALLS,BOGUS", err: `unknown relation type "BOGUS"`},
		{name: "empty value", raw: "", err: "--relation cannot be empty"},
		{name: "only commas", raw: " , ,", err: "--relation cannot be empty"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, err := appendRelationFilter(tc.start, tc.raw)
			if tc.err != "" {
				if err == nil || !strings.Contains(err.Error(), tc.err) {
					t.Fatalf("appendRelationFilter(%q) = %v, %v; want error containing %q", tc.raw, got, err, tc.err)
				}
				return
			}
			if err != nil || !slices.Equal(got, tc.want) {
				t.Fatalf("appendRelationFilter(%q) = %v, %v; want %v", tc.raw, got, err, tc.want)
			}
		})
	}
}

// The unknown-type error lists every type the provider emits, so the caller can
// correct the value without a second lookup.
func TestRelationFilterErrorListsEveryValidType(t *testing.T) {
	_, err := appendRelationFilter(nil, "BOGUS")
	if err == nil {
		t.Fatal("BOGUS was accepted")
	}
	if strings.Contains(err.Error(), "\n") {
		t.Fatalf("error is not one line: %q", err)
	}
	for _, relation := range sem.Capabilities().SupportedRelationTypes {
		if !strings.Contains(err.Error(), relation) {
			t.Fatalf("error does not name %s: %v", relation, err)
		}
	}
}

// A --relation list follows every listed type: the answer is the union of the
// answers for each type alone, CALLS still bringing CONSTRUCTS along.
func TestNeighborsRelationListIsTheUnion(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Files: []sem.FileRecord{{ID: "file-main", Path: "main.go"}},
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Table", QualifiedName: "Table", FilePath: "table.go", StartLine: 1},
			{ID: "caller", Name: "Render", QualifiedName: "Render", FilePath: "main.go", StartLine: 5},
			{ID: "builder", Name: "Build", QualifiedName: "Build", FilePath: "main.go", StartLine: 9},
			{ID: "user", Name: "Use", QualifiedName: "Use", FilePath: "main.go", StartLine: 13},
		},
		Relations: []sem.RelationRecord{
			{FromID: "caller", ToID: "focus", Type: "CALLS"},
			{FromID: "builder", ToID: "focus", Type: "CONSTRUCTS"},
			{FromID: "file-main", ToID: "focus", Type: "IMPORTS"},
			{FromID: "user", ToID: "focus", Type: "USES_TYPE"},
		},
	}
	incoming := func(relation string) []string {
		t.Helper()
		response := buildNeighborResponseOnDisk(snapshot, neighborFlags{
			Symbol: "Table", Relation: relation, Direction: "in", Depth: 1, Limit: 20,
		})
		if len(response.Matches) != 1 {
			t.Fatalf("%s: matches = %#v", relation, response.Matches)
		}
		var got []string
		for _, edge := range response.Matches[0].Incoming {
			got = append(got, edge.Relation+" "+edge.Endpoint.ID)
		}
		slices.Sort(got)
		return got
	}
	calls, imports := incoming("CALLS"), incoming("IMPORTS")
	if !slices.Equal(calls, []string{"CALLS caller", "CONSTRUCTS builder"}) || !slices.Equal(imports, []string{"IMPORTS file-main"}) {
		t.Fatalf("single types: CALLS %v, IMPORTS %v", calls, imports)
	}
	union := slices.Sorted(slices.Values(append(slices.Clone(calls), imports...)))
	if got := incoming("CALLS,IMPORTS"); !slices.Equal(got, union) {
		t.Fatalf("CALLS,IMPORTS = %v, want %v", got, union)
	}
	// Control: a type not listed stays out.
	if got := incoming("CALLS,IMPORTS"); slices.Contains(got, "USES_TYPE user") {
		t.Fatalf("CALLS,IMPORTS kept USES_TYPE: %v", got)
	}
}

// The focused read loads every listed type, so a store-backed answer is the
// same union as the full snapshot's.
func TestNeighborLookupFocusReadsEveryListedType(t *testing.T) {
	for _, tc := range []struct {
		relation string
		want     []string
	}{
		{"CALLS", []string{"CALLS", "CONSTRUCTS"}},
		{"IMPORTS", []string{"IMPORTS"}},
		{"CALLS,IMPORTS", []string{"CALLS", "IMPORTS", "CONSTRUCTS"}},
		{"CONSTRUCTS,CALLS", []string{"CONSTRUCTS", "CALLS"}},
	} {
		focus := neighborLookupFocus(neighborFlags{Symbol: "Table", Relation: tc.relation, Direction: "both"}, t.TempDir())
		hops := focus.focus.Hops
		// An answer that lists callers also counts the uses as a value. That
		// hop reads the focus alone and never widens the walk.
		if slices.Contains(tc.want, "CALLS") {
			if hop := hops[0]; !slices.Equal(hop.Types, []string{valueReferenceRelation}) || !hop.In || hop.Out || !hop.Terminal || !hop.SourceTests {
				t.Fatalf("%s: value reference hop = %+v", tc.relation, hop)
			}
			hops = hops[1:]
		}
		if len(hops) != 2 || !slices.Equal(hops[0].Types, tc.want) {
			t.Fatalf("%s: hops = %+v, want one of %v before the test scope", tc.relation, hops, tc.want)
		}
	}
}

// relationFilterFixture is a committed Go repository: Build calls Print, Print
// calls render, and app.go imports a module dependency go.mod declares, so the
// dependency record has an incoming IMPORTS relation from the file.
func relationFilterFixture(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	write(t, repo, "go.mod", "module example.com/app\n\ngo 1.22\n\nrequire example.com/dep v1.2.0\n")
	write(t, repo, "table.go", `package app

type Table struct{ rows []string }

func render(t *Table) int { return len(t.rows) }

func (t *Table) Print() int { return render(t) }

func Build() int {
	t := &Table{}
	return t.Print()
}
`)
	write(t, repo, "app.go", `package app

import "example.com/dep"

func Run() int { return dep.Do() }
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")
	return repo
}

func runRelationFilterCommand(t *testing.T, repo string, args ...string) (string, error) {
	t.Helper()
	var stdout bytes.Buffer
	env := EntireEnv{RepoRoot: repo, PluginDataDir: filepath.Join(t.TempDir(), "cache")}
	err := Run(t.Context(), Options{Version: "test", Env: env, Stdout: &stdout, Stderr: io.Discard}, args)
	return stdout.String(), err
}

// neighborEdgeKeys decodes a neighbors JSON answer for one focus into sorted
// "direction relation endpoint" keys.
func neighborEdgeKeys(t *testing.T, raw string) []string {
	t.Helper()
	response := decodeLookup[neighborResponse](t, raw)
	if len(response.Matches) != 1 {
		t.Fatalf("matches = %#v", response.Matches)
	}
	var keys []string
	for _, edge := range append(response.Matches[0].Incoming, response.Matches[0].Outgoing...) {
		keys = append(keys, edge.Direction+" "+edge.Relation+" "+edge.Endpoint.ID)
	}
	slices.Sort(keys)
	return keys
}

// An unknown --relation type is an error naming the valid types in every
// command that takes the filter, never a successful empty answer; a list keeps
// the union of its types, in any case.
func TestRelationFilterCommands(t *testing.T) {
	repo := relationFilterFixture(t)
	neighbors := func(symbol string, relation ...string) []string {
		t.Helper()
		args := []string{"neighbors", "--repo", repo, "--symbol", symbol, "--format", "json"}
		for _, value := range relation {
			args = append(args, "--relation", value)
		}
		out, err := runRelationFilterCommand(t, repo, args...)
		if err != nil {
			t.Fatalf("%v: %v", args, err)
		}
		return neighborEdgeKeys(t, out)
	}

	t.Run("unknown type is an error in every command", func(t *testing.T) {
		for _, args := range [][]string{
			{"neighbors", "--repo", repo, "--symbol", "Print", "--relation", "BOGUS"},
			{"neighbors", "--repo", repo, "--symbol", "Print", "--relation", "CALLS,IMPORTS,BOGUS"},
			{"neighbors", "--repo", repo, "--symbol", "Print", "--relation", "CALLS", "--relation", "bogus"},
			{"edges", "--repo", repo, "--format", "ndjson", "--relation", "BOGUS"},
			{"path", "--repo", repo, "--from", "Build", "--to", "render", "--relation", "BOGUS"},
			{"relation-diff", "--repo", repo, "--relation", "BOGUS"},
		} {
			out, err := runRelationFilterCommand(t, repo, args...)
			if code := ExitCode(err); code != ExitError {
				t.Fatalf("%v: exit %d, want %d (err %v)\n%s", args, code, ExitError, err, out)
			}
			for _, want := range []string{`unknown relation type "BOGUS"`, "CALLS", "IMPORTS", "case-insensitive"} {
				if !strings.Contains(err.Error(), want) {
					t.Fatalf("%v: error %q lacks %q", args, err, want)
				}
			}
			if out != "" {
				t.Fatalf("%v: an error printed an answer:\n%s", args, out)
			}
		}
	})

	t.Run("empty value is an error", func(t *testing.T) {
		for _, value := range []string{"", ","} {
			_, err := runRelationFilterCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "Print", "--relation", value)
			if err == nil || !strings.Contains(err.Error(), "--relation cannot be empty") {
				t.Fatalf("--relation %q: %v", value, err)
			}
		}
	})

	t.Run("neighbors list is the union", func(t *testing.T) {
		calls := neighbors("Print", "CALLS")
		if !slices.ContainsFunc(calls, func(key string) bool {
			return strings.HasPrefix(key, "in CALLS ") && strings.HasSuffix(key, ":function:Build")
		}) {
			t.Fatalf("CALLS lacks the caller: %v", calls)
		}
		if !slices.ContainsFunc(calls, func(key string) bool {
			return strings.HasPrefix(key, "out CALLS ") && strings.HasSuffix(key, ":function:render")
		}) {
			t.Fatalf("CALLS lacks the callee: %v", calls)
		}
		dependencyImports := neighbors("example.com/dep", "IMPORTS")
		if !slices.ContainsFunc(dependencyImports, func(key string) bool {
			return strings.HasPrefix(key, "in IMPORTS ") && strings.HasSuffix(key, ":file:app.go")
		}) {
			t.Fatalf("IMPORTS lacks the importing file: %v", dependencyImports)
		}
		for _, tc := range []struct {
			symbol string
			alone  [][]string
		}{
			{"Print", [][]string{calls, neighbors("Print", "IMPORTS")}},
			{"example.com/dep", [][]string{neighbors("example.com/dep", "CALLS"), dependencyImports}},
		} {
			want := slices.Sorted(slices.Values(slices.Concat(tc.alone...)))
			for _, relation := range [][]string{{"CALLS,IMPORTS"}, {"calls,imports"}, {"IMPORTS", "CALLS"}} {
				if got := neighbors(tc.symbol, relation...); !slices.Equal(got, want) {
					t.Fatalf("%s --relation %v = %v, want the union %v", tc.symbol, relation, got, want)
				}
			}
		}
		// The answer names the list it followed.
		out, err := runRelationFilterCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "Print", "--relation", "calls,imports", "--format", "json")
		if err != nil {
			t.Fatal(err)
		}
		if got := decodeLookup[neighborResponse](t, out).Relation; got != "CALLS,IMPORTS" {
			t.Fatalf("relation = %q, want CALLS,IMPORTS", got)
		}
	})

	t.Run("edges list is the union", func(t *testing.T) {
		out, err := runRelationFilterCommand(t, repo, "edges", "--repo", repo, "--format", "ndjson", "--relation", "calls,Imports")
		if err != nil {
			t.Fatal(err)
		}
		types := map[string]int{}
		for _, line := range strings.Split(strings.TrimSpace(out), "\n") {
			var record struct {
				RecordType string `json:"record_type"`
				Type       string `json:"type"`
			}
			if err := json.Unmarshal([]byte(line), &record); err != nil {
				t.Fatalf("decode %q: %v", line, err)
			}
			if record.RecordType == "relation" {
				types[record.Type]++
			}
		}
		if types["CALLS"] == 0 || types["IMPORTS"] == 0 || len(types) != 2 {
			t.Fatalf("relation types = %v, want CALLS and IMPORTS only", types)
		}
	})

	t.Run("snapshot-query list is the union", func(t *testing.T) {
		compact, err := runRelationFilterCommand(t, repo, "snapshot", "--repo", repo, "--format", "compact-ndjson")
		if err != nil {
			t.Fatal(err)
		}
		artifact := filepath.Join(t.TempDir(), "graph.compact.ndjson")
		if err := os.WriteFile(artifact, []byte(compact), 0o600); err != nil {
			t.Fatal(err)
		}
		fileID := "local/" + filepath.Base(repo) + ":file:app.go"
		query := func(relation string) map[string]int {
			t.Helper()
			out, err := runRelationFilterCommand(t, repo, "snapshot-query", "--input", artifact, "--from", fileID, "--relation", relation)
			if err != nil {
				t.Fatalf("--relation %s: %v", relation, err)
			}
			types := map[string]int{}
			for _, line := range strings.Split(strings.TrimSpace(out), "\n") {
				if line == "" {
					continue
				}
				var record sem.RelationRecord
				if err := json.Unmarshal([]byte(line), &record); err != nil {
					t.Fatalf("decode %q: %v", line, err)
				}
				types[record.Type]++
			}
			return types
		}
		imports, defines := query("IMPORTS"), query("DEFINES")
		if imports["IMPORTS"] == 0 || defines["DEFINES"] == 0 || len(imports) != 1 || len(defines) != 1 {
			t.Fatalf("single types: IMPORTS %v, DEFINES %v (file id %s)", imports, defines, fileID)
		}
		if got := query("imports,defines"); got["IMPORTS"] != imports["IMPORTS"] || got["DEFINES"] != defines["DEFINES"] || len(got) != 2 {
			t.Fatalf("imports,defines = %v, want the union of %v and %v", got, imports, defines)
		}
	})
}

// Each command's help says the filter is case-insensitive and takes a list.
func TestRelationFilterHelp(t *testing.T) {
	for _, command := range []string{"neighbors", "edges", "path", "relation-diff", "snapshot-query"} {
		var stdout bytes.Buffer
		if err := Run(t.Context(), Options{Version: "test", Stdout: &stdout, Stderr: io.Discard}, []string{command, "--help"}); err != nil {
			t.Fatalf("help %s: %v", command, err)
		}
		help := strings.Join(strings.Fields(stdout.String()), " ")
		for _, want := range []string{"--relation TYPE[,TYPE...]", "(case-insensitive", "An unknown type is an error that lists the valid ones"} {
			if !strings.Contains(help, want) {
				t.Fatalf("help %s lacks %q:\n%s", command, want, stdout.String())
			}
		}
	}
}

// With a --relation list, the full form (text, and agent within budget) and the
// compact agent form name each edge's type outside CALLS, so mixed types stay
// apart; a single type keeps the compact form unchanged.
func TestNeighborsRelationListTagsEdgeTypes(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Files: []sem.FileRecord{{ID: "file-main", Path: "main.go"}},
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "Table", QualifiedName: "Table", Kind: "type", FilePath: "table.go", StartLine: 1},
			{ID: "caller", Name: "Render", QualifiedName: "Render", Kind: "function", FilePath: "main.go", StartLine: 5},
		},
		Relations: []sem.RelationRecord{
			{FromID: "caller", ToID: "focus", Type: "CALLS", Resolution: "exact"},
			{FromID: "file-main", ToID: "focus", Type: "IMPORTS", Resolution: "import_resolved"},
		},
	}
	response := func(relation string) neighborResponse {
		return buildNeighborResponseOnDisk(snapshot, neighborFlags{Symbol: "Table", Relation: relation, Direction: "in", Depth: 1, Limit: 20})
	}
	listed := response("CALLS,IMPORTS")
	compact := string(compactAgentNeighbors(listed, 4096))
	if !strings.Contains(compact, "< main.go (main.go) [IMPORTS] [import_resolved]") || strings.Contains(compact, "[CALLS]") {
		t.Fatalf("compact agent form with a list:\n%s", compact)
	}
	var full bytes.Buffer
	if err := writeAgentNeighbors(&full, listed); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(full.String(), "IMPORTS") {
		t.Fatalf("full form with a list does not name IMPORTS:\n%s", &full)
	}
	// Control: one type needs no tag in the compact form.
	if single := string(compactAgentNeighbors(response("IMPORTS"), 4096)); strings.Contains(single, "[IMPORTS]") {
		t.Fatalf("compact agent form with one type tagged it:\n%s", single)
	}
}

// The value-reference disclosure says value references are missing from
// callers; a list that already follows X-ENTIRE:REFERENCES must not say so,
// while any other list that includes CALLS still does.
func TestNeighborsValueReferenceDisclosureWithRelationList(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "focus", Name: "target", QualifiedName: "target", Kind: "function", Language: "Go", FilePath: "a.go", StartLine: 1},
		},
	}
	for _, tc := range []struct {
		relation string
		want     bool
	}{
		{"CALLS", true},
		{"CALLS,IMPORTS", true},
		{"CALLS,X-ENTIRE:REFERENCES", false},
		{"IMPORTS", false},
	} {
		response := buildNeighborResponseOnDisk(snapshot, neighborFlags{Symbol: "target", Relation: tc.relation, Direction: "in", Depth: 1, Limit: 20})
		if got := hasWarningCode(response.Warnings, valueReferenceDisclosureCode); got != tc.want {
			t.Fatalf("--relation %s: disclosure %v, want %v", tc.relation, got, tc.want)
		}
	}
}

// A next step that narrows an ambiguous name repeats the whole list.
func TestNeighborNextStepRepeatsRelationList(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{
			{ID: "run-a", Name: "Run", QualifiedName: "A.Run", Kind: "method", FilePath: "a.go", StartLine: 1},
			{ID: "run-b", Name: "Run", QualifiedName: "B.Run", Kind: "method", FilePath: "b.go", StartLine: 1},
		},
	}
	flags := neighborFlags{Symbol: "Run", Relation: "CALLS,IMPORTS", Direction: "in", Depth: 1, Limit: 20}
	response := buildNeighborResponseOnDisk(snapshot, flags)
	if !response.DisambiguationRequired {
		t.Fatalf("Run is not ambiguous: %#v", response)
	}
	steps := neighborNextSteps(response, flags)
	if len(steps) != 1 {
		t.Fatalf("next steps = %#v", steps)
	}
	if index := slices.Index(steps[0].Args, "--relation"); index < 0 || index+1 >= len(steps[0].Args) || steps[0].Args[index+1] != "CALLS,IMPORTS" {
		t.Fatalf("next step does not repeat the list: %v", steps[0].Args)
	}
}

// snapshot-query checks --relation against the types this build emits and the
// types the loaded snapshot carries, so a type from a newer build stays
// queryable while a type neither knows is an error.
func TestSnapshotQueryAcceptsTypesTheSnapshotCarries(t *testing.T) {
	repo := relationFilterFixture(t)
	compact, err := runRelationFilterCommand(t, repo, "snapshot", "--repo", repo, "--format", "compact-ndjson")
	if err != nil {
		t.Fatal(err)
	}
	// Rename one relation type to one this build does not emit and re-encode.
	var encoded bytes.Buffer
	encoder := sem.NewCompactSnapshotEncoder(&encoded)
	var from string
	if _, err := sem.DecodeCompactSnapshot(strings.NewReader(compact), func(record any) error {
		if relation, ok := record.(sem.RelationRecord); ok && relation.Type == "IMPORTS" && from == "" {
			relation.Type = "X-LATER:LINKS"
			from = relation.FromID
			record = relation
		}
		return encoder.Encode(record)
	}); err != nil {
		t.Fatal(err)
	}
	if from == "" {
		t.Fatal("fixture has no IMPORTS relation")
	}
	artifact := filepath.Join(t.TempDir(), "graph.compact.ndjson")
	if err := os.WriteFile(artifact, encoded.Bytes(), 0o600); err != nil {
		t.Fatal(err)
	}
	out, err := runRelationFilterCommand(t, repo, "snapshot-query", "--input", artifact, "--from", from, "--relation", "x-later:links")
	if err != nil || !strings.Contains(out, `"type":"X-LATER:LINKS"`) {
		t.Fatalf("a type the snapshot carries: %v\n%s", err, out)
	}
	_, err = runRelationFilterCommand(t, repo, "snapshot-query", "--input", artifact, "--from", from, "--relation", "BOGUS")
	if code := ExitCode(err); code != ExitError || !strings.Contains(err.Error(), `unknown relation type "BOGUS"`) || !strings.Contains(err.Error(), "X-LATER:LINKS") {
		t.Fatalf("an unknown type: exit %d, %v", code, err)
	}
}

// The store-backed focused read follows the whole list: after index --head, a
// --head lookup with a list is served by the focused load and answers the same
// union as the full load of the working tree.
func TestNeighborsRelationListFocusedLoad(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "1")
	repo := relationFilterFixture(t)
	cache := filepath.Join(t.TempDir(), "cache")
	run := func(args ...string) (string, string) {
		t.Helper()
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: cache, TraceLoad: true}, Stdout: &stdout, Stderr: &stderr}, args)
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, &stderr)
		}
		return stdout.String(), stderr.String()
	}
	run("index", "--repo", repo, "--head", "--profile", "full", "--format", "json")
	for _, symbol := range []string{"Print", "example.com/dep"} {
		head, stderr := run("neighbors", "--repo", repo, "--head", "--symbol", symbol, "--relation", "CALLS,IMPORTS", "--format", "json")
		if load := focusGuardLoad(stderr); load != "focused" {
			t.Fatalf("%s: served by the %q load, want focused\n%s", symbol, load, stderr)
		}
		worktree, _ := run("neighbors", "--repo", repo, "--symbol", symbol, "--relation", "CALLS,IMPORTS", "--format", "json")
		if got, want := neighborEdgeKeys(t, head), neighborEdgeKeys(t, worktree); !slices.Equal(got, want) || len(got) == 0 {
			t.Fatalf("%s: focused %v, full %v", symbol, got, want)
		}
	}
}

func TestValueReferencesExcludeScopedTests(t *testing.T) {
	snapshot := sem.ProviderSnapshot{
		Relations: []sem.RelationRecord{
			{Type: valueReferenceRelation, FromID: "production", ToID: "target"},
			{Type: valueReferenceRelation, FromID: "test", ToID: "target"},
			{Type: valueReferenceRelation, FromID: "helper", ToID: "target"},
			{Type: "TESTS", FromID: "test", ToID: "file", Evidence: []sem.Evidence{{Kind: sem.TestScopeEvidenceKind}}},
			{Type: "TESTS", FromID: "helper", ToID: "file", Evidence: []sem.Evidence{{Kind: sem.TestSupportEvidenceKind}}},
		},
	}
	for _, name := range []string{"production", "test", "helper", "target"} {
		snapshot.Symbols = append(snapshot.Symbols, sem.SymbolRecord{
			ID: name, Name: name, Kind: "function", FilePath: "src/lib.rs", Language: "Rust",
		})
	}
	flags := neighborFlags{Symbol: "target", Relation: "CALLS", Direction: "in", Limit: 10}
	for _, exclude := range []bool{false, true} {
		flags.ExcludeTests = exclude
		got := buildNeighborResponseFromReader(snapshot, flags, nil).Matches
		want := 3
		if exclude {
			want = 1
		}
		if len(got) != 1 || got[0].ValueReferencesTotal != want || len(got[0].ValueReferences) != want ||
			(exclude && got[0].ValueReferences[0].Endpoint.Name != "production") {
			t.Fatalf("exclude tests %v: %+v", exclude, got)
		}
	}
}
