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
	if !response.Found || response.Direction != "forward" || !slices.Equal(chain, []string{"main>Start", "Start>Helper", "Helper>Leaf"}) {
		t.Fatalf("path: %+v", response)
	}
	if response.Steps[0].Detail != "a.Start" || response.Steps[0].Line != 11 {
		t.Fatalf("first hop call site: %+v", response.Steps[0])
	}

	// A path that only runs the other way is shown and marked reverse.
	reverse := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "Leaf", "--to", "Start", "--format", "json"))
	if !reverse.Found || reverse.Direction != "reverse" || reverse.Hops != 2 {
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

	// --undirected reaches health from Start through their shared callee.
	undirected := decodeLookup[pathResponse](t, mustLookup(t, repo, "path", "--from", "Start", "--to", "health", "--undirected", "--format", "json"))
	if !undirected.Found || undirected.Hops != 2 || !undirected.Steps[1].Against {
		t.Fatalf("undirected: %+v", undirected)
	}
	text := mustLookup(t, repo, "path", "--from", "main", "--to", "Leaf")
	if !strings.Contains(text, "Path from main to Leaf, 3 hop(s):") || !strings.Contains(text, "-CALLS-> Start (pkg/a/a.go:5)") {
		t.Fatalf("text path:\n%s", text)
	}
}

func TestUnresolvedListsExternalCallsWithReason(t *testing.T) {
	repo := newLookupFixture(t)
	response := decodeLookup[unresolvedResponse](t, mustLookup(t, repo, "unresolved", "--symbol", "logOnly", "--format", "json"))
	if response.Total != 1 || response.ResolvedCalls != 0 || response.Calls[0].Status != "external" ||
		response.Calls[0].Resolution != "import_external" || response.Calls[0].Reason == "" ||
		response.Calls[0].CallText != "fmt.Println" || response.Calls[0].Line != 20 || response.Note == "" {
		t.Fatalf("logOnly: %+v", response)
	}
	// Control: Helper's one call is resolved, so nothing is listed.
	control := decodeLookup[unresolvedResponse](t, mustLookup(t, repo, "unresolved", "--symbol", "Helper", "--format", "json"))
	if control.Total != 0 || control.ResolvedCalls != 1 {
		t.Fatalf("Helper: %+v", control)
	}
	// File scope covers every caller in the file.
	file := decodeLookup[unresolvedResponse](t, mustLookup(t, repo, "unresolved", "--file", "cmd/app/main.go", "--format", "json"))
	if file.ByStatus["external"] != 2 || file.ResolvedCalls != 2 {
		t.Fatalf("file scope: %+v", file)
	}
	text := mustLookup(t, repo, "unresolved", "--symbol", "logOnly")
	if !strings.Contains(text, "external logOnly -> fmt.Println `fmt.Println`") || !strings.Contains(text, "Not listed: calls the graph could not attach") {
		t.Fatalf("text:\n%s", text)
	}
	if _, code := runLookup(t, repo, "unresolved", "--symbol", "NoSuchSymbol"); code != ExitNoMatch {
		t.Fatalf("unknown symbol: exit %d", code)
	}
}

// The heuristic and ambiguous classes depend on what a language's resolver
// records, so they are pinned on records written here.
func TestUnresolvedClassifiesHeuristicAndAmbiguousRecords(t *testing.T) {
	caller := sem.SymbolRecord{ID: "r:Go:a.go:function:Caller", Name: "Caller", QualifiedName: "Caller", Kind: "function", FilePath: "a.go", StartLine: 1, EndLine: 9}
	one := sem.SymbolRecord{ID: "r:Go:b.go:method:T.Run", Name: "Run", QualifiedName: "T.Run", Kind: "method", FilePath: "b.go", StartLine: 3}
	two := sem.SymbolRecord{ID: "r:Go:b.go:method:U.Run", Name: "Run", QualifiedName: "U.Run", Kind: "method", FilePath: "b.go", StartLine: 7}
	named := sem.SymbolRecord{ID: "r:Go:c.go:function:Guess", Name: "Guess", QualifiedName: "Guess", Kind: "function", FilePath: "c.go", StartLine: 1}
	exact := sem.SymbolRecord{ID: "r:Go:c.go:function:Known", Name: "Known", QualifiedName: "Known", Kind: "function", FilePath: "c.go", StartLine: 5}
	site := func(detail string) []sem.Evidence {
		return []sem.Evidence{{Kind: "call_site", FilePath: "a.go", StartLine: 1, EndLine: 9, Detail: detail}}
	}
	snapshot := sem.ProviderSnapshot{
		Symbols: []sem.SymbolRecord{caller, one, two, named, exact},
		Relations: []sem.RelationRecord{
			{FromID: caller.ID, ToID: one.ID, Type: "CALLS", Confidence: 0.6, Resolution: "signature", Evidence: site("x.Run")},
			{FromID: caller.ID, ToID: two.ID, Type: "CALLS", Confidence: 0.6, Resolution: "signature", Evidence: site("x.Run")},
			{FromID: caller.ID, ToID: named.ID, Type: "CALLS", Confidence: 0.5, Resolution: "name_only", Evidence: site("Guess")},
			{FromID: caller.ID, ToID: exact.ID, Type: "CALLS", Confidence: 0.92, Resolution: "exact", Evidence: site("Known")},
		},
	}
	response, ok := buildUnresolvedResponse(snapshot, unresolvedFlags{graphLookupFlags: newGraphLookupFlags(10), Symbol: "Caller"}, nil)
	if !ok || response.Total != 2 || response.ResolvedCalls != 1 {
		t.Fatalf("response: %+v", response)
	}
	byStatus := map[string]unresolvedCall{}
	for _, call := range response.Calls {
		byStatus[call.Status] = call
	}
	ambiguous := byStatus["ambiguous"]
	if ambiguous.Target.ID != one.ID || len(ambiguous.Candidates) != 1 || ambiguous.Candidates[0].ID != two.ID {
		t.Fatalf("ambiguous: %+v", ambiguous)
	}
	if heuristic := byStatus["heuristic"]; heuristic.Target.ID != named.ID || heuristic.Provenance != sem.ProvenanceAmbiguous {
		t.Fatalf("heuristic: %+v", heuristic)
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

func TestImpactNamesUnresolvedCallees(t *testing.T) {
	repo := newLookupFixture(t)
	only := mustLookup(t, repo, "impact", "--symbol", "logOnly")
	if !strings.Contains(only, "- 1 external callee, not resolved to a definition here: fmt.Println (entire graph unresolved --symbol cmd/app/main.go:19)") {
		t.Fatalf("external callee not named:\n%s", only)
	}
	// Control: with an internal callee, the external count keeps its old line.
	main := mustLookup(t, repo, "impact", "--symbol", "main")
	if !strings.Contains(main, "external callee (--format json for names)") {
		t.Fatalf("main:\n%s", main)
	}
	// A callable with no recorded callee says calls can go unrecorded.
	dispatch := mustLookup(t, repo, "impact", "--symbol", "Dispatch")
	if !strings.Contains(dispatch, "IMPACT DEGENERATE: Dispatch has no callers, callees or type consumers; no callee recorded: calls the graph could not resolve to any target leave no record, read pkg/b/b.go:13-15") {
		t.Fatalf("Dispatch:\n%s", dispatch)
	}
	// Control: a type with no relations gets no callee note.
	if typ := mustLookup(t, repo, "impact", "--symbol", "U", "--file", "pkg/b/b.go"); strings.Contains(typ, "no callee recorded") {
		t.Fatalf("type got a callee note:\n%s", typ)
	}
	steps := decodeLookup[impactResponse](t, mustLookup(t, repo, "impact", "--symbol", "logOnly", "--format", "json")).NextSteps
	var verbs []string
	for _, step := range steps {
		verbs = append(verbs, step.Args[0])
	}
	if !slices.Contains(verbs, "unresolved") || !slices.Contains(verbs, "file") {
		t.Fatalf("impact next steps: %+v", steps)
	}
	def := decodeLookup[defResponse](t, mustLookup(t, repo, "def", "Leaf", "--format", "json"))
	if len(def.NextSteps) != 2 || def.NextSteps[0].Command != "entire graph impact --symbol pkg/b/b.go:3" {
		t.Fatalf("def next steps: %+v", def.NextSteps)
	}
}
