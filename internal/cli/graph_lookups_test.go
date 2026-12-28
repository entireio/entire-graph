package cli

import (
	"bytes"
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// The lookups of trail #3490, end to end: each test runs the CLI on a Git
// repository written to disk, parsed by the engine, through the same Run the
// binary calls.

var lookupFixtureFiles = map[string]string{
	"go.mod": "module example.invalid/fx\n\ngo 1.22\n",
	"cmd/app/main.go": `package main

import (
	"fmt"
	"net/http"

	"example.invalid/fx/pkg/a"
)

func main() {
	a.Start()
	http.HandleFunc("/health", health)
}

func health(w http.ResponseWriter, r *http.Request) {
	a.Helper()
}

func logOnly() {
	fmt.Println("x")
}

func mainly() {}
`,
	"pkg/a/a.go": `package a

import "example.invalid/fx/pkg/b"

func Start() {
	Helper()
}

func Helper() {
	b.Leaf()
}
`,
	"pkg/b/b.go": `package b

func Leaf() {}

type T struct{}

func (T) Run() {}

type U struct{}

func (U) Run() {}

func Dispatch(x interface{ Run() }) {
	x.Run()
}
`,
	".github/workflows/ci.yml": `name: CI
on: push
jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - run: go test ./...
`,
	"deploy/cron.yaml": `apiVersion: batch/v1
kind: CronJob
metadata:
  name: nightly
spec:
  schedule: "0 3 * * *"
`,
	"deploy/web.yaml": `apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
`,
}

func newLookupFixture(t *testing.T) string {
	t.Helper()
	return newRiskScopeRepo(t, lookupFixtureFiles)
}

// runLookup runs one command against repo with its own cache and returns
// stdout and the exit code.
func runLookup(t *testing.T, repo string, args ...string) (string, int) {
	t.Helper()
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: filepath.Join(t.TempDir(), "cache")}, Stdout: &stdout, Stderr: &stderr}, args)
	code := ExitCode(err)
	if code == ExitError {
		t.Fatalf("%v: %v\n%s", args, err, stderr.String())
	}
	return stdout.String(), code
}

func decodeLookup[T any](t *testing.T, raw string) T {
	t.Helper()
	var value T
	if err := json.Unmarshal([]byte(raw), &value); err != nil {
		t.Fatalf("decode %q: %v", raw, err)
	}
	return value
}

func TestFileCardListsDefinitionsImportsAndImporters(t *testing.T) {
	repo := newLookupFixture(t)
	out, code := runLookup(t, repo, "file", "pkg/a/a.go", "--format", "json")
	if code != 0 {
		t.Fatalf("exit %d", code)
	}
	card := decodeLookup[fileCardResponse](t, out)
	var names []string
	for _, symbol := range card.Symbols {
		names = append(names, symbol.Name)
	}
	if !card.Found || card.Path != "pkg/a/a.go" || !slices.Equal(names, []string{"Start", "Helper"}) {
		t.Fatalf("defines: %+v", card)
	}
	if len(card.Imports) != 1 || card.Imports[0].Target.FilePath != "pkg/b/b.go" || card.Imports[0].Target.External || card.Imports[0].Resolution != "import_resolved" {
		t.Fatalf("imports: %+v", card.Imports)
	}
	if len(card.ImportedBy) != 1 || card.ImportedBy[0].FilePath != "cmd/app/main.go" {
		t.Fatalf("imported by: %+v", card.ImportedBy)
	}
	if len(card.NextSteps) == 0 || card.NextSteps[0].Args[0] != "impact" {
		t.Fatalf("next steps: %+v", card.NextSteps)
	}

	// Control: main.go imports one internal file and two external packages,
	// internal first, and nothing imports it.
	main := decodeLookup[fileCardResponse](t, mustLookup(t, repo, "file", "app/main.go", "--format", "json"))
	if main.Path != "cmd/app/main.go" || main.ImportsTotal != 3 || main.Imports[0].Target.External || !main.Imports[1].Target.External || main.ImportedByTotal != 0 {
		t.Fatalf("main.go card: %+v", main)
	}

	// Text names the same facts.
	text := mustLookup(t, repo, "file", "pkg/a/a.go")
	for _, want := range []string{"pkg/a/a.go — Go", "- function Start (5-7)", "- pkg/b/b.go", "Imported by (1):\n- cmd/app/main.go"} {
		if !strings.Contains(text, want) {
			t.Fatalf("text card lacks %q:\n%s", want, text)
		}
	}

	// Negative: a path no file has is exit 2 with same-named candidates.
	missing, code := runLookup(t, repo, "file", "lib/a.go", "--format", "json")
	answer := decodeLookup[fileCardResponse](t, missing)
	if code != ExitNoMatch || answer.Found || !slices.Equal(answer.Candidates, []string{"pkg/a/a.go"}) {
		t.Fatalf("missing file: exit %d %+v", code, answer)
	}
}

func mustLookup(t *testing.T, repo string, args ...string) string {
	t.Helper()
	out, code := runLookup(t, repo, args...)
	if code != 0 {
		t.Fatalf("%v: exit %d\n%s", args, code, out)
	}
	return out
}

func TestPathFindsShortestRecordedChain(t *testing.T) {
	repo := newLookupFixture(t)
	response := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "main", "--to", "Leaf", "--format", "json"))
	var chain []string
	for _, step := range response.Steps {
		chain = append(chain, step.From.Name+">"+step.To.Name)
	}
	if !response.Found || response.Direction != "forward" || response.ViaExternal || !slices.Equal(chain, []string{"main>health", "health>Helper", "Helper>Leaf"}) {
		t.Fatalf("path: %+v", response)
	}
	if response.Steps[0].Detail != "health" || response.Steps[0].Line != 12 {
		t.Fatalf("first hop call site: %+v", response.Steps[0])
	}

	// A path that only runs the other way is shown and marked reverse.
	reverse := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "Leaf", "--to", "Start", "--format", "json"))
	if !reverse.Found || reverse.Direction != "reverse" || reverse.Hops != 2 || reverse.ViaExternal {
		t.Fatalf("reverse: %+v", reverse)
	}

	// Negative: no recorded call connects Leaf and Dispatch; exit 2.
	out, code := runLookup(t, repo, "path", "--from", "Leaf", "--to", "Dispatch", "--format", "json")
	none := decodeLookup[pathResponse](t, out)
	if code != ExitNoMatch || none.Found || len(none.Steps) != 0 {
		t.Fatalf("no path: exit %d %+v", code, none)
	}
	if _, code := runLookup(t, repo, "path", "--from", "NoSuchSymbol", "--to", "Leaf"); code != ExitNoMatch {
		t.Fatalf("unknown symbol: exit %d", code)
	}

	// --undirected reaches health from Start in two hops through their shared
	// caller main (Start <- main -> health).
	undirected := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "Start", "--to", "health", "--undirected", "--format", "json"))
	if !undirected.Found || undirected.Hops != 2 || !undirected.Steps[0].Against || undirected.Steps[1].Against {
		t.Fatalf("undirected: %+v", undirected)
	}
	text := mustLookup(t, repo, "path", "--from", "main", "--to", "Leaf")
	if !strings.Contains(text, "Path from main to Leaf, 3 hop(s):") || !strings.Contains(text, "-CALLS-> health (cmd/app/main.go:15)") {
		t.Fatalf("text path:\n%s", text)
	}
}

func TestPathUndirectedSharedCallees(t *testing.T) {
	const both = `import relay

def north():
    relay.send()
    fold()

def south():
    relay.send()
    fold()

def fold():
    pass
`
	const external = `import relay

def north():
    relay.send()

def south():
    relay.send()
`
	// The local route via stage and fold takes three hops.
	shorterExternal := strings.Replace(both, "    fold()", "    stage()", 1) + "\ndef stage():\n    fold()\n"
	separate := strings.Replace(external, "relay.send()", "relay.receive()", 1)
	for _, tc := range []struct {
		name, source, via string
	}{
		{"local tie", both, "fold"},
		{"only external", external, "relay.send"},
		{"shorter external", shorterExternal, "relay.send"},
		{"no shared callee", separate, ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := newRiskScopeRepo(t, map[string]string{"routes.py": tc.source})
			args := []string{"path", "--from", "north", "--to", "south", "--undirected"}
			raw, code := runLookup(t, repo, append(args, "--format", "json")...)
			path := decodeLookup[pathResponse](t, raw)
			text, textCode := runLookup(t, repo, args...)
			if tc.via == "" {
				if code != ExitNoMatch || textCode != ExitNoMatch || path.Found || len(path.Steps) != 0 ||
					!strings.Contains(text, "No recorded path") || strings.Contains(raw, `"via_external"`) {
					t.Fatalf("no path: exits %d/%d\n%s\n%s", code, textCode, raw, text)
				}
				return
			}
			if code != 0 || textCode != 0 || !path.Found || path.Direction != "undirected" || path.Hops != 2 ||
				len(path.Steps) != 2 || path.Steps[0].To.QualifiedName != tc.via || !path.Steps[1].Against ||
				!strings.Contains(text, "-CALLS-> "+tc.via+" (") {
				t.Fatalf("want two hops through %s: exits %d/%d\n%s\n%s", tc.via, code, textCode, raw, text)
			}
			wantExternal := tc.via == "relay.send"
			if path.Steps[0].To.External != wantExternal || path.ViaExternal != wantExternal ||
				strings.Contains(text, "(external symbol)") != wantExternal {
				t.Fatalf("want external = %t\n%s\n%s", wantExternal, raw, text)
			}
			// Sharing a callee never makes one caller reach the other.
			raw, code = runLookup(t, repo, "path", "--from", "north", "--to", "south", "--format", "json")
			if code != ExitNoMatch || decodeLookup[pathResponse](t, raw).Found || strings.Contains(raw, `"via_external"`) {
				t.Fatalf("directed path: exit %d\n%s", code, raw)
			}
		})
	}
}

func TestPathUndirectedPrefersLocalBeforeRoutesRejoin(t *testing.T) {
	// Both first hops are local. The two routes rejoin at bridge, so the
	// choice of prefix matters even before the search reaches south.
	repo := newRiskScopeRepo(t, map[string]string{"routes.py": `import relay

def north():
    first()
    second()

def first():
    relay.send()

def second():
    fold()

def fold():
    pass

def bridge():
    relay.send()
    fold()

def south():
    bridge()
`})
	path := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "north", "--to", "south", "--undirected", "--max-depth", "4", "--format", "json"))
	var chain []string
	for _, step := range path.Steps {
		chain = append(chain, step.To.QualifiedName)
	}
	if path.ViaExternal || !slices.Equal(chain, []string{"second", "fold", "bridge", "south"}) {
		t.Fatalf("expected the local four-hop path, got %v", chain)
	}
}

func TestEntryPointsListsRoutesMainsAndJobs(t *testing.T) {
	repo := newLookupFixture(t)
	response := decodeLookup[entryPointResponse](t, mustLookup(t, repo, "entry-points", "--format", "json"))
	var got []string
	for _, entry := range response.EntryPoints {
		got = append(got, entry.Kind+":"+entry.Name+"@"+entry.Handler.Name)
	}
	want := []string{"route:/health@health", "main:main@main", "job:jobs.test@test", "job:CronJob.nightly@nightly"}
	if !slices.Equal(got, want) {
		t.Fatalf("entry points:\n got %v\nwant %v", got, want)
	}
	// Controls: mainly is not main, and a Deployment is not a job.
	for _, entry := range response.EntryPoints {
		if entry.Name == "mainly" || strings.HasPrefix(entry.Name, "Deployment.") {
			t.Fatalf("not an entry point: %+v", entry)
		}
	}
	routes := decodeLookup[entryPointResponse](t, mustLookup(t, repo, "entry-points", "--kind", "route", "--format", "json"))
	if routes.Total != 1 || routes.EntryPoints[0].Protocol != "http" || routes.EntryPoints[0].Handler.FilePath != "cmd/app/main.go" {
		t.Fatalf("routes: %+v", routes)
	}
	if _, code := runLookup(t, repo, "entry-points", "--kind", "tool"); code != ExitNoMatch {
		t.Fatalf("no tools: exit %d", code)
	}
}

func TestEdgesFilterByConfidenceResolutionAndProvenance(t *testing.T) {
	repo := newLookupFixture(t)
	calls := func(args ...string) []sem.RelationRecord {
		t.Helper()
		out := mustLookup(t, repo, append([]string{"edges", "--relation", "CALLS"}, args...)...)
		var relations []sem.RelationRecord
		for _, line := range strings.Split(strings.TrimSpace(out), "\n") {
			var record struct {
				RecordType string `json:"record_type"`
				sem.RelationRecord
			}
			if err := json.Unmarshal([]byte(line), &record); err != nil {
				t.Fatal(err)
			}
			if record.RecordType == "relation" {
				relations = append(relations, record.RelationRecord)
			}
		}
		return relations
	}
	all := calls()
	below := calls("--confidence-below", "0.8")
	external := calls("--resolution", "import_external")
	ambiguous := calls("--provenance", "AMBIGUOUS")
	atLeast := calls("--min-confidence", "0.9")
	if len(all) < 5 || len(below) == 0 || len(below) >= len(all) {
		t.Fatalf("all %d, below 0.8 %d", len(all), len(below))
	}
	for _, relation := range below {
		if relation.Confidence >= 0.8 {
			t.Fatalf("not below 0.8: %+v", relation)
		}
	}
	for _, relation := range atLeast {
		if relation.Confidence < 0.9 {
			t.Fatalf("below 0.9: %+v", relation)
		}
	}
	for _, relation := range external {
		if relation.Resolution != "import_external" {
			t.Fatalf("resolution: %+v", relation)
		}
	}
	if len(external) != 2 || len(ambiguous) != 2 || len(atLeast) != 1 || atLeast[0].Resolution != "exact" {
		t.Fatalf("external %d, ambiguous %d, at least 0.9 %+v", len(external), len(ambiguous), atLeast)
	}
	// Filters combine.
	if both := calls("--min-confidence", "0.9", "--resolution", "import_external"); len(both) != 0 {
		t.Fatalf("combined filters: %+v", both)
	}
	for _, bad := range [][]string{{"--min-confidence", "2"}, {"--confidence-below", "x"}, {"--provenance", "GUESSED"}} {
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &stdout, Stderr: &stderr}, append([]string{"edges"}, bad...))
		if err == nil {
			t.Fatalf("%v was accepted", bad)
		}
	}
}

func TestRelationDiffComparesWorkingTreeAndRevisions(t *testing.T) {
	repo := newLookupFixture(t)
	clean := decodeLookup[relationDiffResponse](t, mustLookup(t, repo, "relation-diff", "--format", "json"))
	if clean.AddedTotal+clean.RemovedTotal+clean.ChangedTotal != 0 {
		t.Fatalf("clean tree: %+v", clean)
	}
	edited := `package a

import "example.invalid/fx/pkg/b"

func Start() {
	Helper()
}

func Helper() {
	b.Dispatch(nil)
}
`
	write(t, repo, "pkg/a/a.go", edited)
	worktree := decodeLookup[relationDiffResponse](t, mustLookup(t, repo, "relation-diff", "--relation", "CALLS", "--format", "json"))
	if worktree.Head != "working tree" || worktree.AddedTotal != 1 || worktree.RemovedTotal != 1 ||
		worktree.Added[0].From.Name != "Helper" || worktree.Added[0].To.Name != "Dispatch" ||
		worktree.Removed[0].From.Name != "Helper" || worktree.Removed[0].To.Name != "Leaf" {
		t.Fatalf("working tree diff: %+v", worktree)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "edit")
	// HEAD~1 is not HEAD, so its side is built from its own tree.
	revisions := decodeLookup[relationDiffResponse](t, mustLookup(t, repo, "relation-diff", "--base", "HEAD~1", "--head", "HEAD", "--relation", "CALLS", "--format", "json"))
	if revisions.AddedTotal != 1 || revisions.RemovedTotal != 1 || revisions.Added[0].To.Name != "Dispatch" || revisions.Removed[0].To.Name != "Leaf" ||
		revisions.BaseCommit == revisions.HeadCommit || revisions.BaseCommit == "" {
		t.Fatalf("revision diff: %+v", revisions)
	}
	// The reverse comparison swaps the lists.
	backwards := decodeLookup[relationDiffResponse](t, mustLookup(t, repo, "relation-diff", "--base", "HEAD", "--head", "HEAD~1", "--relation", "CALLS", "--format", "json"))
	if backwards.Added[0].To.Name != "Leaf" || backwards.Removed[0].To.Name != "Dispatch" {
		t.Fatalf("backwards: %+v", backwards)
	}
	text := mustLookup(t, repo, "relation-diff", "--base", "HEAD~1", "--head", "HEAD", "--relation", "CALLS")
	if !strings.Contains(text, "1 added, 1 removed, 0 changed") || !strings.Contains(text, "+ Helper -CALLS-> Dispatch") {
		t.Fatalf("text:\n%s", text)
	}
}

func TestNeighborsAndImpactAnswerSeveralSymbols(t *testing.T) {
	repo := newLookupFixture(t)
	out := mustLookup(t, repo, "neighbors", "--symbol", "Start", "--symbol", "Helper", "--direction", "out", "--format", "json")
	lines := strings.Split(strings.TrimSpace(out), "\n")
	if len(lines) != 2 {
		t.Fatalf("want one JSON answer per symbol, got %d:\n%s", len(lines), out)
	}
	first, second := decodeLookup[neighborResponse](t, lines[0]), decodeLookup[neighborResponse](t, lines[1])
	if first.Query != "Start" || second.Query != "Helper" || len(second.Matches) != 1 || second.Matches[0].Outgoing[0].Endpoint.Name != "Leaf" {
		t.Fatalf("answers: %+v / %+v", first, second)
	}
	if len(first.NextSteps) == 0 || first.NextSteps[0].Args[0] != "impact" {
		t.Fatalf("next steps: %+v", first.NextSteps)
	}
	text, code := runLookup(t, repo, "impact", "--symbol", "Start", "--symbol", "NoSuchSymbol")
	if code != ExitNoMatch || !strings.Contains(text, "== Start ==") || !strings.Contains(text, "== NoSuchSymbol ==") {
		t.Fatalf("impact several: exit %d\n%s", code, text)
	}
	// Control: one --symbol answers exactly as before, with no header.
	single := mustLookup(t, repo, "impact", "--symbol", "Start")
	if strings.Contains(single, "== Start ==") {
		t.Fatalf("single symbol got a header:\n%s", single)
	}
}

// The post-edit hook asks for up to eight definitions on a dirty tree. Count
// actual loads instead of depending on how fast the machine can rebuild it.
func TestImpactBatchLoadsEditedWorktreeOnce(t *testing.T) {
	repo := newLookupFixture(t)
	write(t, repo, "pkg/a/late.go", "package a\nfunc Late() {}\nfunc CheckLate() { Late() }\n")
	names := []string{"Start", "Helper", "Leaf", "Dispatch", "mainly", "health", "CheckLate", "Late"}
	args := []string{"impact", "--depth", "1", "--limit", "3", "--format", "json"}
	for _, name := range names {
		args = append(args, "--symbol", name)
	}
	var stdout, stderr bytes.Buffer
	env := EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir(), TraceLoad: true}
	if err := Run(t.Context(), Options{Version: "test", Env: env, Stdout: &stdout, Stderr: &stderr}, args); err != nil {
		t.Fatalf("impact: %v\n%s", err, stderr.String())
	}
	lines := strings.Split(strings.TrimSpace(stdout.String()), "\n")
	if len(lines) != len(names) {
		t.Fatalf("got %d answers for %d symbols", len(lines), len(names))
	}
	for i, line := range lines {
		answer := decodeLookup[impactResponse](t, line)
		if answer.Focus == nil || answer.Focus.Name != names[i] {
			t.Fatalf("want %s, got %+v", names[i], answer.Focus)
		}
		if names[i] == "Late" && (len(answer.Callers.Entries) != 1 || answer.Callers.Entries[0].Endpoint.Name != "CheckLate") {
			t.Fatalf("missing edited caller: %+v", answer.Callers)
		}
	}
	if strings.Count(stderr.String(), "entire-graph: index load ") != 1 || !strings.Contains(stderr.String(), "index load full") {
		t.Fatalf("want one full working-tree load, got:\n%s", stderr.String())
	}
}

func TestImpactBatchKeepsFocusedReadsSeparate(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "1")
	repo, cache := newLookupFixture(t), t.TempDir()
	mustLookup(t, repo, "index", "--head", "--cache-dir", cache, "--format", "json")
	var stdout, stderr bytes.Buffer
	opts := Options{Version: "test", Env: EntireEnv{RepoRoot: repo, TraceLoad: true}, Stdout: &stdout, Stderr: &stderr}
	args := []string{"impact", "--depth", "1", "--limit", "3", "--cache-dir", cache,
		"--symbol", "mainly", "--symbol", "Leaf", "--format", "json"}
	if err := Run(t.Context(), opts, args); err != nil {
		t.Fatalf("impact: %v\n%s", err, stderr.String())
	}
	lines := strings.Split(strings.TrimSpace(stdout.String()), "\n")
	if len(lines) != 2 || !strings.Contains(stderr.String(), "index load focused") {
		t.Fatalf("expected focused lookup and two answers: %s\n%s", stderr.String(), stdout.String())
	}
	// The first focus has no relationship to Leaf or its caller.
	second := decodeLookup[impactResponse](t, lines[1])
	if second.Focus == nil || second.Focus.Name != "Leaf" || second.Callers.Direct != 1 ||
		len(second.Callers.Entries) != 1 || second.Callers.Entries[0].Endpoint.Name != "Helper" {
		t.Fatalf("second focus lost its caller: %+v", second.Callers)
	}
}

func TestJSONAnswersCarryNextSteps(t *testing.T) {
	repo := newLookupFixture(t)
	steps := decodeLookup[impactResponse](t, mustLookup(t, repo, "impact", "--symbol", "Start", "--format", "json")).NextSteps
	var verbs []string
	for _, step := range steps {
		verbs = append(verbs, step.Args[0])
	}
	if !slices.Equal(verbs, []string{"neighbors", "file"}) || steps[1].Command != "entire graph file --path pkg/a/a.go" ||
		steps[0].Command != "entire graph neighbors --symbol Start --file pkg/a/a.go --line 5 --kind function --direction in --depth 2 --format agent" {
		t.Fatalf("impact next steps: %+v", steps)
	}
	def := decodeLookup[defResponse](t, mustLookup(t, repo, "def", "Leaf", "--format", "json"))
	if len(def.NextSteps) != 2 || def.NextSteps[0].Command != "entire graph impact --symbol Leaf --file pkg/b/b.go --line 3 --kind function" {
		t.Fatalf("def next steps: %+v", def.NextSteps)
	}
	// A hint reads the view the answer read: the committed tree, the profile
	// and the policy files go with it.
	ignore := filepath.Join(t.TempDir(), "ignore")
	write(t, filepath.Dir(ignore), "ignore", "deploy/\n")
	scoped := decodeLookup[defResponse](t, mustLookup(t, repo, "def", "Leaf", "--format", "json", "--head", "--profile", "fast", "--ignore-file", ignore))
	if want := []string{"impact", "--symbol", "Leaf", "--file", "pkg/b/b.go", "--line", "3", "--kind", "function", "--head", "--profile", "fast", "--ignore-file", ignore}; len(scoped.NextSteps) == 0 || !slices.Equal(scoped.NextSteps[0].Args, want) {
		t.Fatalf("scoped def next steps: %+v", scoped.NextSteps)
	}
	// No hint names a command this binary does not dispatch.
	for _, step := range append(steps, def.NextSteps...) {
		if _, ok := findCommandDoc(step.Args[0]); !ok {
			t.Fatalf("next step names an unknown command: %+v", step)
		}
	}
}

// A manifest's dependency records are reached only by the IMPORTS of the files
// that use the package: the file card shows both ends, and path says why no
// path between symbols ends at one instead of reporting a bare miss.
func TestLookupsReadManifestDependencyRecords(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"package.json": "{\n  \"name\": \"app\",\n  \"dependencies\": {\n    \"left-pad\": \"1.3.0\"\n  }\n}\n",
		"src/a.js":     "import leftPad from \"left-pad\";\nimport { util } from \"./b.js\";\n\nexport function pad(s) {\n  return leftPad(util(s), 5);\n}\n",
		"src/b.js":     "export function util(s) {\n  return s.trim();\n}\n",
	})
	manifest := decodeLookup[fileCardResponse](t, mustLookup(t, repo, "file", "package.json", "--format", "json"))
	var dependency bool
	for _, symbol := range manifest.Symbols {
		dependency = dependency || (symbol.Kind == "dependency" && symbol.Name == "left-pad")
	}
	if !dependency || manifest.ImportedByTotal != 1 || manifest.ImportedBy[0].FilePath != "src/a.js" {
		t.Fatalf("manifest card: %+v", manifest)
	}
	importer := decodeLookup[fileCardResponse](t, mustLookup(t, repo, "file", "src/a.js", "--format", "json"))
	var linked bool
	for _, item := range importer.Imports {
		linked = linked || (item.Target.Kind == "dependency" && item.Target.FilePath == "package.json" && !item.Target.External)
	}
	if !linked {
		t.Fatalf("importer card lacks the dependency record: %+v", importer.Imports)
	}
	if text := mustLookup(t, repo, "file", "src/a.js"); !strings.Contains(text, "- dependency left-pad (package.json:4)") {
		t.Fatalf("text card:\n%s", text)
	}

	out, code := runLookup(t, repo, "path", "--from", "pad", "--to", "left-pad", "--relation", "CALLS,IMPORTS", "--format", "json")
	response := decodeLookup[pathResponse](t, out)
	if code != ExitNoMatch || response.Found || !response.DependencyEnd || len(response.NextSteps) != 1 ||
		!slices.Equal(response.NextSteps[0].Args, []string{"impact", "--symbol", "left-pad", "--file", "package.json", "--line", "4", "--kind", "dependency"}) {
		t.Fatalf("path to a dependency record: exit %d %+v", code, response)
	}
	// Control: a path between code symbols in the same files is found.
	if found := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "pad", "--to", "util", "--format", "json")); !found.Found || found.Hops != 1 || found.DependencyEnd {
		t.Fatalf("control path: %+v", found)
	}
}

func TestSeveralSymbolsShareTheBudgetAndReportTheFirstMiss(t *testing.T) {
	repo := newLookupFixture(t)
	// Text: the headers and both answers fit the one budget.
	text, code := runLookup(t, repo, "impact", "--symbol", "Start", "--symbol", "Helper", "--max-context-bytes", "400")
	if code != 0 || len(text) > 400 || !strings.Contains(text, "== Start ==") || !strings.Contains(text, "== Helper ==") {
		t.Fatalf("shared budget: exit %d, %d bytes\n%s", code, len(text), text)
	}
	// A budget too small for the headers and a byte per name is refused.
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &stdout, Stderr: &stderr},
		[]string{"impact", "--symbol", "Start", "--symbol", "Helper", "--max-context-bytes", "20"})
	if ExitCode(err) != ExitError || stdout.Len() != 0 {
		t.Fatalf("tiny budget: %v, %q", err, stdout.String())
	}
	// JSON: one object per name.
	out := mustLookup(t, repo, "impact", "--symbol", "Start", "--symbol", "Helper", "--format", "json")
	lines := strings.Split(strings.TrimSpace(out), "\n")
	if len(lines) != 2 || decodeLookup[impactResponse](t, lines[1]).Query != "Helper" {
		t.Fatalf("JSON answers: %s", out)
	}
	// Exit status: a miss outranks an ambiguous name, whatever the order.
	for _, order := range [][]string{{"Run", "NoSuchSymbol"}, {"NoSuchSymbol", "Run"}} {
		if _, code := runLookup(t, repo, "impact", "--symbol", order[0], "--symbol", order[1]); code != ExitNoMatch {
			t.Fatalf("%v: exit %d, want %d", order, code, ExitNoMatch)
		}
	}
	if _, code := runLookup(t, repo, "impact", "--symbol", "Run", "--symbol", "Start"); code != ExitAmbiguous {
		t.Fatalf("ambiguous and found: exit %d, want %d", code, ExitAmbiguous)
	}
}

func TestEntryPointsListFileBasedRoutes(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"package.json":                 "{\n  \"name\": \"web\"\n}\n",
		"src/app/api/hello/route.ts":   "export async function GET() {\n  return new Response(\"hi\");\n}\n",
		"src/app/api/hello/helpers.ts": "export function format(s: string) {\n  return s;\n}\n",
	})
	response := decodeLookup[entryPointResponse](t, mustLookup(t, repo, "entry-points", "--kind", "route", "--format", "json"))
	if response.Total != 1 || response.EntryPoints[0].Handler.Name != "GET" || response.EntryPoints[0].Handler.FilePath != "src/app/api/hello/route.ts" || response.EntryPoints[0].Name != "/api/hello" {
		t.Fatalf("file-based route: %+v", response)
	}
}

func TestPathRejectsLimitAndLookupsKeepProviderWarnings(t *testing.T) {
	repo := newLookupFixture(t)
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &stdout, Stderr: &stderr},
		[]string{"path", "--from", "main", "--to", "Leaf", "--limit", "3"})
	if err == nil || !strings.Contains(err.Error(), "--max-depth") {
		t.Fatalf("path --limit: %v", err)
	}
	// A truncated inventory is reported by W_FILE_LIMIT alone; every lookup
	// keeps it, in JSON and in text.
	t.Setenv("ENTIRE_GRAPH_MAX_FILES", "2")
	has := func(warnings []sem.ProviderWarning) bool {
		for _, warning := range warnings {
			if warning.Code == "W_FILE_LIMIT" {
				return true
			}
		}
		return false
	}
	card, _ := runLookup(t, repo, "file", "go.mod", "--format", "json")
	paths, _ := runLookup(t, repo, "path", "--from", "main", "--to", "Leaf", "--format", "json")
	entries, _ := runLookup(t, repo, "entry-points", "--format", "json")
	diff, _ := runLookup(t, repo, "relation-diff", "--format", "json")
	if !has(decodeLookup[fileCardResponse](t, card).Warnings) || !has(decodeLookup[pathResponse](t, paths).Warnings) ||
		!has(decodeLookup[entryPointResponse](t, entries).Warnings) || !has(decodeLookup[relationDiffResponse](t, diff).Warnings) {
		t.Fatalf("W_FILE_LIMIT dropped:\n%s\n%s\n%s\n%s", card, paths, entries, diff)
	}
	if text, _ := runLookup(t, repo, "entry-points"); !strings.Contains(text, "W_FILE_LIMIT") {
		t.Fatalf("text drops W_FILE_LIMIT:\n%s", text)
	}
}

func TestRelationDiffReportsChangedFiltersByFileAndLimits(t *testing.T) {
	symbol := func(name, file string, line int) sem.SymbolRecord {
		return sem.SymbolRecord{ID: "r:Go:" + file + ":function:" + name, Name: name, QualifiedName: name, Kind: "function", FilePath: file, StartLine: line}
	}
	caller, callee, other := symbol("Caller", "a.go", 1), symbol("Callee", "b.go", 1), symbol("Other", "c.go", 1)
	call := func(from, to sem.SymbolRecord, confidence float64, resolution string) sem.RelationRecord {
		return sem.RelationRecord{FromID: from.ID, ToID: to.ID, Type: "CALLS", Confidence: confidence, Resolution: resolution}
	}
	files := []sem.FileRecord{{ID: "r:file:a.go", Path: "a.go"}, {ID: "r:file:b.go", Path: "b.go"}, {ID: "r:file:c.go", Path: "c.go"}}
	base := sem.ProviderSnapshot{Files: files, Symbols: []sem.SymbolRecord{caller, callee, other}, Relations: []sem.RelationRecord{
		call(caller, callee, 0.68, "name_only"),
	}}
	head := sem.ProviderSnapshot{Files: files, Symbols: []sem.SymbolRecord{caller, callee, other}, Relations: []sem.RelationRecord{
		call(caller, callee, 0.84, "import_resolved"),
		call(other, callee, 0.92, "exact"),
		call(other, caller, 0.92, "exact"),
	}}
	flags := relationDiffFlags{graphLookupFlags: newGraphLookupFlags(10), Base: "HEAD"}
	response := buildRelationDiff(base, head, flags)
	if response.ChangedTotal != 1 || response.Changed[0].Resolution != "import_resolved" || response.Changed[0].BaseResolution != "name_only" ||
		response.Changed[0].BaseConfidence == nil || *response.Changed[0].BaseConfidence != 0.68 || response.AddedTotal != 2 {
		t.Fatalf("changed: %+v", response)
	}
	// --file keeps relations with an end in the file.
	flags.Files = []string{"a.go"}
	if scoped := buildRelationDiff(base, head, flags); scoped.AddedTotal != 1 || scoped.Added[0].To.ID != caller.ID || scoped.ChangedTotal != 1 {
		t.Fatalf("--file: %+v", scoped)
	}
	// --limit truncates each list and says so.
	flags.Files, flags.Limit = nil, 1
	if limited := buildRelationDiff(base, head, flags); len(limited.Added) != 1 || limited.AddedTotal != 2 || !limited.Truncated {
		t.Fatalf("--limit: %+v", limited)
	}
	// The hint reads the head side: a working-tree diff suggests a
	// working-tree impact, a diff ending at another commit suggests nothing.
	steps := relationDiffNextSteps(response, flags, false)
	if len(steps) != 1 || slices.Contains(steps[0].Args, "--head") {
		t.Fatalf("working-tree hint: %+v", steps)
	}
	flags.Head = "HEAD~1"
	if steps := relationDiffNextSteps(response, flags, false); steps != nil {
		t.Fatalf("hint for a commit impact cannot read: %+v", steps)
	}
	if steps := relationDiffNextSteps(response, flags, true); len(steps) != 1 || !slices.Contains(steps[0].Args, "--head") {
		t.Fatalf("HEAD hint: %+v", steps)
	}
}

func TestFileCardTakesPathsAfterTheSeparator(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"-dash.go": "package a\n\nfunc Dash() {}\n"})
	card := decodeLookup[fileCardResponse](t, mustLookup(t, repo, "file", "--format", "json", "--", "-dash.go"))
	if !card.Found || card.Path != "-dash.go" || card.SymbolsTotal != 1 {
		t.Fatalf("path after --: %+v", card)
	}
	// Control: without the separator the dash path reads as a flag.
	var stdout, stderr bytes.Buffer
	if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}, Stdout: &stdout, Stderr: &stderr}, []string{"file", "-dash.go"}); err == nil {
		t.Fatal("a dash path without -- was taken as a path")
	}
}

// A name matching several definitions may itself be the path: the answer
// names the definition it selected, not the first candidate.
func TestPathZeroHopNamesTheSelectedDefinition(t *testing.T) {
	repo := newLookupFixture(t)
	response := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "Run", "--to", "U.Run", "--format", "json"))
	if !response.Found || response.Hops != 0 || response.Start == nil || response.Start.QualifiedName != "U.Run" || len(response.FromMatches) != 2 {
		t.Fatalf("zero-hop path: %+v", response)
	}
	if text := mustLookup(t, repo, "path", "--from", "Run", "--to", "U.Run"); !strings.Contains(text, "- U.Run (pkg/b/b.go:11) is both ends") {
		t.Fatalf("text:\n%s", text)
	}
}

// A hint about a file whose name starts with a dash still names that file.
func TestFileHintsNameDashPaths(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"-dash.go": "package a\n\nfunc Dash() {}\n"})
	def := decodeLookup[defResponse](t, mustLookup(t, repo, "def", "Dash", "--format", "json"))
	if len(def.NextSteps) != 2 || !slices.Equal(def.NextSteps[1].Args, []string{"file", "--path", "-dash.go"}) {
		t.Fatalf("def file hint: %+v", def.NextSteps)
	}
	card := decodeLookup[fileCardResponse](t, mustLookup(t, repo, append(def.NextSteps[1].Args, "--format", "json")...))
	if !card.Found || card.Path != "-dash.go" {
		t.Fatalf("following the hint: %+v", card)
	}
}
