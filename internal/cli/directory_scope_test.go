package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// The sibling sorts ahead of api/ and supplies both a competing definition
// and a real caller. A filter applied only to rendered rows loses local hits.
func directoryScopeRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/path-scope")); err != nil {
		t.Fatal(err)
	}
	commitSearchSessionFixture(t, repo, "two packages sharing a harvest name")
	return repo
}

func TestDirectoryScopeErrorsAndViews(t *testing.T) {
	repo := directoryScopeRepo(t)
	write(t, repo, "fresh/new.py", "def FreshBloom():\n    return 1\n")
	policy := t.TempDir()
	write(t, policy, "ignore", "api/worker/\n")
	env := EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}
	for _, cmd := range [][]string{{"query", "--query"}, {"neighbors", "--symbol"}} {
		t.Run(cmd[0], func(t *testing.T) {
			for _, tc := range []struct {
				args   []string
				reason string
			}{
				{[]string{"--in"}, "--in requires a value"},
				{[]string{"--in="}, "--in requires a non-empty value"},
				{[]string{"--in", "../api"}, "--in requires a directory"},
				{[]string{"--in", repo}, "--in requires a directory"},
				{[]string{"--in", "api", "--in=api"}, "--in was given more than once"},
				{[]string{"--in", "missing"}, `no indexed files under "missing"`},
				{[]string{"--in", "api/flowers.py"}, `no indexed files under "api/flowers.py"`},
				{[]string{"--in", "api/worker", "--ignore-file", filepath.Join(policy, "ignore")}, `no indexed files under "api/worker"`},
				{[]string{"--head", "--in", "fresh"}, `no indexed files under "fresh"`},
			} {
				args := append([]string{cmd[0], cmd[1], "FreshBloom"}, tc.args...)
				var out bytes.Buffer
				err := Run(t.Context(), Options{Env: env, Stdout: &out}, args)
				if ExitCode(err) != ExitError || !strings.Contains(err.Error(), tc.reason) || out.Len() != 0 {
					t.Errorf("%v: want error containing %q and no answer, got %v and %s", args, tc.reason, err, &out)
				}
			}
			runExitCodeCase(t, env, exitCodeCase{args: []string{cmd[0], cmd[1], "FreshBloom", "--in", "fresh"}, json: true, stdout: "fresh/new.py"})
			runExitCodeCase(t, env, exitCodeCase{args: []string{cmd[0], cmd[1], "LegacyWorker", "--in", "."}, json: true, stdout: "api-old/legacy.py"})
			runExitCodeCase(t, env, exitCodeCase{args: []string{cmd[0], cmd[1], "ZzzQqq", "--in", "api"}, code: ExitNoMatch, json: true})
		})
	}
}

func TestDirectoryScopeRequiresIndexedFiles(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "excluded/bloom.go", "//go:build ignore\n\npackage excluded\n\nfunc Bloom() {}\n")
	write(t, repo, "indexed/empty.go", "package indexed\n")
	write(t, repo, "unclassified/macro.inc", "#define Bloom 1\n")
	commitSearchSessionFixture(t, repo, "only one directory has an indexed file")
	env := EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}
	for _, cmd := range [][]string{{"query", "--query"}, {"neighbors", "--symbol"}} {
		t.Run(cmd[0], func(t *testing.T) {
			for _, view := range [][]string{{"--head", "--no-cache"}, {"--no-cache"}, {"--head"}, {}} {
				args := append([]string{cmd[0], cmd[1], "Bloom"}, view...)
				for _, dir := range []string{"excluded", "unclassified"} {
					var out bytes.Buffer
					err := Run(t.Context(), Options{Env: env, Stdout: &out}, append(args, "--in", dir))
					if ExitCode(err) != ExitError || !strings.Contains(err.Error(), `no indexed files under "`+dir+`"`) || out.Len() != 0 {
						t.Errorf("%v --in %s: want empty scope error with no answer, got %v and %s", args, dir, err, &out)
					}
				}
				// A valid file need not define a symbol or match the query.
				runExitCodeCase(t, env, exitCodeCase{args: append(args, "--in", "indexed"), code: ExitNoMatch, json: true})
			}
		})
	}
}

func TestNeighborsDirectoryScope(t *testing.T) {
	repo := directoryScopeRepo(t)
	cache := t.TempDir()
	run := func(symbol string, code int, args ...string) neighborResponse {
		t.Helper()
		var out bytes.Buffer
		base := []string{"neighbors", "--repo", repo, "--head", "--cache-dir", cache, "--symbol", symbol}
		err := Run(t.Context(), Options{Stdout: &out}, append(base, args...))
		if ExitCode(err) != code {
			t.Fatalf("%s %v: want exit %d, got %v\n%s", symbol, args, code, err, &out)
		}
		var response neighborResponse
		if err := json.Unmarshal(out.Bytes(), &response); err != nil {
			t.Fatal(err)
		}
		return response
	}
	whole := run("CollectNectar", 0, "--depth", "2")
	if len(whole.Matches) != 1 || len(whole.Matches[0].Paths) != 6 {
		t.Fatalf("expected three callers and two callees before filtering: %+v", whole.Matches)
	}
	for _, extra := range [][]string{{"--no-cache"}, {}} {
		got := run("CollectNectar", 0, append([]string{"--in=./api/", "--limit", "2", "--depth", "2"}, extra...)...)
		if got.Truncated || len(got.Matches) != 1 {
			t.Fatalf("an excluded neighbor used a slot: %+v", got)
		}
		m := got.Matches[0]
		if len(m.Incoming) != 2 || m.Incoming[0].Endpoint.Name != "Hive" || m.Incoming[1].Endpoint.Name != "LocalWorker" ||
			len(m.Outgoing) != 1 || m.Outgoing[0].Endpoint.Name != "Distill" || len(m.Paths) != 2 {
			t.Fatalf("expected the two paths inside api/: %+v", m)
		}
	}
	if got := run("Harvest", ExitAmbiguous); got.FocusMatchesTotal != 2 {
		t.Fatalf("missing competing definition: %+v", got.Matches)
	}
	if got := run("Harvest", 0, "--in", "api"); len(got.Matches) != 1 || got.Matches[0].Symbol.FilePath != "api/flowers.py" {
		t.Fatalf("wrong scoped definition: %+v", got.Matches)
	}
	if got := run("Harvest", ExitNoMatch, "--in", "api", "--file", "api-old/legacy.py"); len(got.Matches) != 0 {
		t.Fatalf("a file selector escaped the directory: %+v", got.Matches)
	}
	// Worker is exact only outside api. The focused store must fall back to
	// the full symbol list to suggest LocalWorker, as a cold lookup does.
	for _, extra := range [][]string{{"--no-cache"}, {}} {
		fuzzy := run("Worker", ExitNoMatch, append([]string{"--in", "api"}, extra...)...)
		if !fuzzy.FuzzyMatch || len(fuzzy.Matches) != 1 || fuzzy.Matches[0].Symbol.Name != "LocalWorker" ||
			len(fuzzy.NextSteps) != 1 || !slices.Contains(fuzzy.NextSteps[0].Args, "--in") {
			t.Fatalf("wrong scoped suggestions: %+v", fuzzy)
		}
	}
}

func TestNeighborsDirectoryScopeCompleteness(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "1")
	repo := t.TempDir()
	write(t, repo, "bay/tide.go", "package bay\nfunc Tide() int { return 1 }\nfunc Read() int { return Tide() }\n")
	write(t, repo, "hill/broken.py", "def broken(:\n    return ?\n")
	write(t, repo, "hill/data.json", `["`+strings.Repeat("x", 100_000)+`"]`)
	commitSearchSessionFixture(t, repo, "unrelated diagnostics outside bay")
	env := EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir(), TraceLoad: true}
	run := func(load, view string) neighborResponse {
		t.Helper()
		var out, trace bytes.Buffer
		args := []string{"neighbors", "--symbol", "Tide", "--in", "bay", view}
		if err := Run(t.Context(), Options{Env: env, Stdout: &out, Stderr: &trace}, args); err != nil {
			t.Fatalf("%v: %v\n%s", args, err, &trace)
		}
		if got := focusGuardLoad(trace.String()); got != load {
			t.Fatalf("%v: got %q load, want %q\n%s", args, got, load, &trace)
		}
		got := decodeLookup[neighborResponse](t, out.String())
		if len(got.Matches) != 1 || len(got.Matches[0].Incoming) != 1 || got.Matches[0].Incoming[0].Endpoint.Name != "Read" {
			t.Fatalf("%v: unexpected callers: %+v", args, got.Matches)
		}
		scope := got.CompletenessScope
		if scope.Language != "Go" || scope.OtherFailures != 2 || !slices.Equal(scope.OtherLanguages, []string{"JSON 1", "Python 1"}) {
			t.Errorf("%v (%s): wrong language attribution: %+v", args, load, scope)
		}
		return got
	}
	// The first HEAD lookup builds the index. The second must use the focused load.
	for _, tc := range []struct{ load, view string }{
		{"full", "--head"}, {"focused", "--head"}, {"full", "--no-cache"},
	} {
		got := run(tc.load, tc.view)
		scope := got.CompletenessScope
		if len(got.PartialFailures) != 2 || got.PartialFailures[0].FilePath != "hill/broken.py" || got.PartialFailures[1].FilePath != "hill/data.json" {
			t.Errorf("%v: missing repository diagnostics: %+v", tc, got.PartialFailures)
		}
		if scope.LanguageFiles != 1 || scope.LanguageFailed != 0 || len(scope.InScopeFailures) != 0 || got.EvidenceState != "confirmed" {
			t.Errorf("%v: unrelated failures changed Go evidence: %+v, %s", tc, scope, got.EvidenceState)
		}
	}
	write(t, repo, "bay/broken.go", "package bay\nfunc Broken( {\n")
	got := run("full", "--no-cache")
	scope := got.CompletenessScope
	if len(got.PartialFailures) != 3 || scope.LanguageFiles != 2 || scope.LanguageFailed != 1 ||
		len(scope.InScopeFailures) != 1 || scope.InScopeFailures[0].FilePath != "bay/broken.go" || got.EvidenceState != "requires_verification" {
		t.Errorf("missing local Go failure: %+v, %s", scope, got.EvidenceState)
	}
}

func TestDirectoryScopeMissHints(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "api/flowers.py", "def Hive():\n    return 1\n")
	write(t, repo, ".graphignore", "hidden*.py\n")
	// Five alphabetically earlier mentions fill the entire hint list unless
	// the directory gate is applied before the cap.
	for _, path := range []string{"a1", "a2", "a3", "a4", "a5", "api"} {
		write(t, repo, path+"/hidden.py", "def NightBloom():\n    return 2\n")
	}
	commitSearchSessionFixture(t, repo, "one ignored mention inside the directory")
	for _, cmd := range [][]string{{"query", "--query"}, {"neighbors", "--symbol"}} {
		var out bytes.Buffer
		args := append(cmd, "NightBloom", "--repo", repo, "--head", "--in", "api", "--format", "text")
		err := Run(t.Context(), Options{Stdout: &out}, args)
		if ExitCode(err) != ExitNoMatch || !strings.Contains(out.String(), "appears in 1 file(s)") ||
			!strings.Contains(out.String(), "api/hidden.py (repo_ignored") {
			t.Fatalf("%s: want only the local mention, got %v and %s", cmd[0], err, &out)
		}
	}
}

func TestQueryDirectoryScopeBypassesOpaquePayloads(t *testing.T) {
	repo := directoryScopeRepo(t)
	session := filepath.Join(t.TempDir(), "search.json")
	first := searchInHeadSession(t, repo, session, "", "LegacyWorker")
	scoped := searchInHeadSession(t, repo, session, "", "CollectNectar", "--in", "api")
	again := searchInHeadSession(t, repo, session, "", "LocalWorker")
	if !strings.Contains(first, "api-old/") || strings.Contains(scoped, "api-old/") ||
		!strings.Contains(scoped, "api/") || !strings.HasSuffix(again, first) {
		t.Fatalf("scope leaked across session answers: %q, %q, %q", first, scoped, again)
	}
	// A pre-delivered answer has no scope metadata either.
	env := EntireEnv{RepoRoot: repo, PresearchPath: session}
	runExitCodeCase(t, env, exitCodeCase{args: []string{"query", "Harvest", "--in=api", "--top-k=1"}, json: true, stdout: "api/flowers.py"})
	runExitCodeCase(t, env, exitCodeCase{args: []string{"query", "Harvest", "--in=missing"}, code: ExitError, reason: "no indexed files"})
}
