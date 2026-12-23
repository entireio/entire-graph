package cli

import (
	"bytes"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"
)

// exitCodeFixture is a committed Go repository with one unique name (Foo), one
// name declared twice (Run) and none called Nope.
func exitCodeFixture(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	write(t, repo, "a.go", `package a

func Foo() int { return Bar() }

func Bar() int { return 1 }

type T struct{}

func (T) Run() {}

type U struct{}

func (U) Run() {}
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")
	return repo
}

// brokenFixture is a committed repository whose only Python file fails to parse.
func brokenFixture(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	write(t, repo, "ok.py", "def ok():\n    return 1\n")
	write(t, repo, "broken.py", "def broken(:\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")
	return repo
}

type exitCodeCase struct {
	name   string
	args   []string
	code   int
	reason string // substring of the error (the stderr line); empty = no error expected
	json   bool   // stdout must be one JSON document
	stdout string // substring stdout must contain
}

func runExitCodeCase(t *testing.T, env EntireEnv, tc exitCodeCase) {
	t.Helper()
	var stdout, stderr bytes.Buffer
	err := Run(t.Context(), Options{Version: "test", Env: env, Stdout: &stdout, Stderr: &stderr}, tc.args)
	if got := ExitCode(err); got != tc.code {
		t.Fatalf("%v: exit %d, want %d (err: %v)\nstdout:\n%s", tc.args, got, tc.code, err, &stdout)
	}
	if tc.reason != "" && (err == nil || !strings.Contains(err.Error(), tc.reason)) {
		t.Fatalf("%v: reason %q does not contain %q", tc.args, err, tc.reason)
	}
	if err != nil && strings.Contains(err.Error(), "\n") {
		t.Fatalf("%v: reason is not one line: %q", tc.args, err)
	}
	if tc.json {
		var doc map[string]any
		if decodeErr := json.NewDecoder(bytes.NewReader(stdout.Bytes())).Decode(&doc); decodeErr != nil {
			t.Fatalf("%v: stdout is not JSON: %v\n%s", tc.args, decodeErr, &stdout)
		}
	}
	if tc.stdout != "" && !strings.Contains(stdout.String(), tc.stdout) {
		t.Fatalf("%v: stdout does not contain %q:\n%s", tc.args, tc.stdout, &stdout)
	}
}

// TestCommandExitCodeTable is the documented exit-status contract, one row per
// command and outcome. A miss or an ambiguous name still prints its answer.
func TestCommandExitCodeTable(t *testing.T) {
	repo := exitCodeFixture(t)
	broken := brokenFixture(t)
	empty := t.TempDir()
	git(t, empty, "init")
	env := EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()}
	r := func(args ...string) []string { return append(args, "--repo", repo) }
	for _, tc := range []exitCodeCase{
		// query
		{name: "query hit", args: r("query", "--query", "Foo", "--format", "text"), code: 0, stdout: "a.go:3"},
		{name: "query miss text", args: r("query", "--query", "zzzqqq", "--format", "text"), code: ExitNoMatch, reason: `query: no results for "zzzqqq"`},
		{name: "query miss json", args: r("query", "--query", "zzzqqq", "--format", "json"), code: ExitNoMatch, reason: "no results", json: true},
		{name: "query miss agent", args: r("query", "--query", "zzzqqq", "--format", "agent"), code: ExitNoMatch, reason: "no results"},
		{name: "query budget dropped every result", args: r("query", "--query", "Foo", "--format", "json", "--max-context-bytes", "20"), code: 0, json: true},
		{name: "query positional first", args: []string{"query", "Foo", "--repo", repo, "--format", "text"}, code: 0, stdout: "a.go:3"},
		{name: "query --json alias", args: r("query", "--json", "--query", "Foo"), code: 0, json: true},
		{name: "query --flag=value", args: []string{"query", "--repo=" + repo, "--query=Foo", "--format=text"}, code: 0, stdout: "a.go:3"},
		{name: "query repeated --query", args: r("query", "--query", "Foo", "--query", "Bar"), code: ExitError, reason: "--query was given more than once"},
		// def
		{name: "def hit", args: r("def", "Foo"), code: 0, stdout: "function Foo"},
		{name: "def miss", args: r("def", "Nope"), code: ExitNoMatch, reason: `def: no symbol named "Nope"`, stdout: "No symbols matched"},
		{name: "def miss json", args: r("def", "--format", "json", "Nope"), code: ExitNoMatch, json: true},
		{name: "def ambiguous", args: r("def", "Run"), code: ExitAmbiguous, reason: `"Run" matches 2 definitions`, stdout: "U::Run"},
		{name: "def one miss among hits", args: r("def", "Foo", "Run", "Nope"), code: ExitNoMatch, reason: "Nope"},
		{name: "def --json alias", args: r("def", "--json", "Foo"), code: 0, json: true},
		// neighbors
		{name: "neighbors hit", args: r("neighbors", "--symbol", "Foo"), code: 0, json: true},
		{name: "neighbors miss", args: r("neighbors", "--symbol", "Nope"), code: ExitNoMatch, reason: "no symbol named", json: true},
		{name: "neighbors miss agent", args: r("neighbors", "--symbol", "Nope", "--format", "agent"), code: ExitNoMatch, stdout: "No symbols matched"},
		{name: "neighbors ambiguous", args: r("neighbors", "--symbol", "Run", "--format", "text"), code: ExitAmbiguous, reason: "matches 2 definitions"},
		{name: "neighbors --json alias", args: r("neighbors", "--symbol", "Foo", "--json"), code: 0, json: true},
		{name: "neighbors --json conflicts", args: r("neighbors", "--symbol", "Foo", "--json", "--format", "text"), code: ExitError, reason: "--json conflicts with --format text"},
		// impact
		{name: "impact hit", args: r("impact", "--symbol", "Foo"), code: 0, stdout: "Foo — function"},
		{name: "impact miss", args: r("impact", "--symbol", "Nope"), code: ExitNoMatch, reason: `impact: no symbol named "Nope"`, stdout: "No symbols matched"},
		{name: "impact miss json", args: r("impact", "--symbol", "Nope", "--format", "json"), code: ExitNoMatch, json: true},
		{name: "impact fuzzy", args: r("impact", "--symbol", "fo_o"), code: ExitNoMatch, reason: "closest candidates shown"},
		{name: "impact ambiguous", args: r("impact", "--symbol", "Run"), code: ExitAmbiguous, reason: "matches 2 definitions", stdout: "U.Run"},
		{name: "impact narrowed", args: r("impact", "--symbol", "Run", "--file", "a.go", "--line", "9"), code: 0},
		{name: "impact --flag=value", args: []string{"impact", "--repo=" + repo, "--symbol=Foo"}, code: 0, stdout: "Foo — function"},
		{name: "impact repeated --symbol", args: r("impact", "--symbol", "Nope", "--symbol", "Foo"), code: ExitError, reason: "--symbol was given more than once"},
		{name: "impact boolean with value", args: r("impact", "--symbol", "Foo", "--head=true"), code: ExitError, reason: "--head does not take a value"},
		// index and health
		{name: "index ok", args: r("index", "--format", "json"), code: 0, json: true},
		{name: "index strict ok", args: r("index", "--strict", "--format", "json"), code: 0, json: true},
		{name: "index broken", args: []string{"index", "--repo", broken, "--format", "json"}, code: 0, json: true},
		{name: "index strict broken", args: []string{"index", "--repo", broken, "--strict", "--format", "json"}, code: ExitIncomplete, reason: "index --strict: graph health is unsafe; 1 file(s)", json: true},
		{name: "health broken", args: []string{"health", "--repo", broken}, code: 0, stdout: "Graph health: unsafe"},
		{name: "health strict broken", args: []string{"health", "--repo", broken, "--strict"}, code: ExitIncomplete, reason: "health --strict", stdout: "Graph health: unsafe"},
		{name: "health strict json", args: []string{"health", "--repo", broken, "--strict", "--json"}, code: ExitIncomplete, json: true},
		{name: "index no commits", args: []string{"index", "--repo", empty}, code: ExitError, reason: "no commits yet"},
		{name: "health no commits", args: []string{"health", "--repo", empty}, code: ExitError, reason: "--repo <path>"},
		// JSON spelling on --json commands
		{name: "diff --format json", args: r("diff", "--format", "json", "--base", "HEAD", "--head", "HEAD"), code: 0, json: true},
		{name: "diff --json", args: r("diff", "--json", "--base", "HEAD", "--head", "HEAD"), code: 0, json: true},
		{name: "diff no commits", args: []string{"diff", "--repo", empty, "--base", "HEAD", "--head", "HEAD"}, code: ExitError, reason: "no commits yet"},
		{name: "capabilities --format json", args: []string{"capabilities", "--format", "json"}, code: 0, json: true},
		{name: "version --format json", args: []string{"version", "--format", "json"}, code: 0, json: true},
	} {
		t.Run(tc.name, func(t *testing.T) { runExitCodeCase(t, env, tc) })
	}
}

// TestOutsideRepositoryNamesRepoFlag runs from a directory that is not a
// checkout, without --repo: the error says so and names --repo instead of
// printing the Git command line that failed.
func TestOutsideRepositoryNamesRepoFlag(t *testing.T) {
	t.Setenv("GIT_CEILING_DIRECTORIES", "")
	t.Chdir(t.TempDir())
	for _, args := range [][]string{
		{"impact", "--symbol", "Foo"},
		{"query", "--query", "Foo"},
		{"index"},
		{"diff", "--base", "HEAD", "--head", "HEAD"},
	} {
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{PluginDataDir: t.TempDir()}}, args)
		if ExitCode(err) != ExitError || err == nil {
			t.Fatalf("%v: err %v", args, err)
		}
		message := err.Error()
		if !strings.Contains(message, "not a Git repository") || !strings.Contains(message, "--repo") || strings.Contains(message, "git rev-parse") {
			t.Fatalf("%v: message %q", args, message)
		}
	}
}

func TestNormalizeCommandArgs(t *testing.T) {
	for _, tc := range []struct {
		command string
		in      []string
		want    []string
		err     string
	}{
		{"impact", []string{"--symbol=Foo", "--repo=."}, []string{"--symbol", "Foo", "--repo", "."}, ""},
		{"impact", []string{"--symbol=a=b"}, []string{"--symbol", "a=b"}, ""},
		{"query", []string{"--query", "--x=y"}, []string{"--query", "--x=y"}, ""},
		{"impact", []string{"--symbol", "A", "--symbol=B"}, nil, "--symbol was given more than once"},
		{"query", []string{"--ignore-file", "a", "--ignore-file=b"}, []string{"--ignore-file", "a", "--ignore-file", "b"}, ""},
		{"edges", []string{"--relation", "CALLS", "--relation", "IMPORTS"}, []string{"--relation", "CALLS", "--relation", "IMPORTS"}, ""},
		{"query", []string{"--json", "foo"}, []string{"foo", "--format", "json"}, ""},
		{"query", []string{"--json", "--format", "json"}, []string{"--format", "json"}, ""},
		{"query", []string{"--json", "--format=text"}, nil, "--json conflicts with --format text"},
		{"diff", []string{"--format", "json", "--base", "A"}, []string{"--base", "A", "--json"}, ""},
		{"diff", []string{"--format=text"}, []string{}, ""},
		{"diff", []string{"--format", "yaml"}, nil, "--format must be json or text"},
		{"diff", []string{"--json", "--", "--format=json"}, []string{"--json", "--", "--format=json"}, ""},
		{"diff", []string{"--head", "HEAD"}, []string{"--head", "HEAD"}, ""},
		{"health", []string{"--json"}, []string{"--json"}, ""},
		{"health", []string{"--json", "--format", "text"}, nil, "--json conflicts"},
		{"context", []string{"--task", "x", "--json"}, []string{"--task", "x"}, ""},
		{"context", []string{"--format", "text"}, nil, "only writes JSON"},
		{"impact", []string{"--head=true"}, nil, "--head does not take a value"},
		{"impact", []string{"--unknown=1"}, []string{"--unknown", "1"}, ""},
		{"impact", []string{"--symbol"}, []string{"--symbol"}, ""},
		{"hook", []string{"--x=y"}, []string{"--x=y"}, ""},
		{"search", []string{"--top-k=3"}, []string{"--top-k", "3"}, ""},
		{"analyze", []string{"--format=json"}, []string{"--json"}, ""},
	} {
		got, err := normalizeCommandArgs(tc.command, tc.in)
		if tc.err != "" {
			if err == nil || !strings.Contains(err.Error(), tc.err) {
				t.Fatalf("%s %v: err %v, want %q", tc.command, tc.in, err, tc.err)
			}
			continue
		}
		if err != nil {
			t.Fatalf("%s %v: %v", tc.command, tc.in, err)
		}
		if !reflect.DeepEqual(got, tc.want) {
			t.Fatalf("%s %v: got %q, want %q", tc.command, tc.in, got, tc.want)
		}
	}
}

// TestCommandArgSpecsMatchParsers keeps the normalizer's table in step with
// the parsers it feeds: every flag the table says takes a value must be one the
// parser refuses without a value, and the base arguments must parse.
func TestCommandArgSpecsMatchParsers(t *testing.T) {
	parsers := map[string]struct {
		base  []string
		parse func([]string) error
	}{
		"query":          {nil, func(a []string) error { _, _, err := parseSearchFlags(a); return err }},
		"index":          {nil, func(a []string) error { _, _, err := parseIndexFlags(a); return err }},
		"def":            {[]string{"X"}, func(a []string) error { _, err := parseDefFlags(a); return err }},
		"neighbors":      {[]string{"--symbol", "X"}, func(a []string) error { _, err := parseNeighborFlags(a); return err }},
		"impact":         {[]string{"--symbol", "X"}, func(a []string) error { _, err := parseImpactFlags(a); return err }},
		"explain":        {nil, func(a []string) error { _, err := parseExplainFlags(a); return err }},
		"context":        {[]string{"--task", "x"}, func(a []string) error { _, err := parseContextFlags(a); return err }},
		"snapshot":       {nil, func(a []string) error { _, _, err := parseProviderFlags(a); return err }},
		"snapshot-query": {[]string{"--input", "x", "--symbol", "X"}, func(a []string) error { _, err := parseSnapshotQueryFlags(a); return err }},
		"diff":           {nil, func(a []string) error { _, _, err := parseDiffFlags(a); return err }},
		"risk":           {nil, func(a []string) error { _, err := parseRiskFlags(a); return err }},
		"stats":          {nil, func(a []string) error { _, _, err := parseStatsFlags(a); return err }},
	}
	for command, parser := range parsers {
		spec, ok := commandArgSpecFor(command)
		if !ok {
			t.Fatalf("%s has no argument spec", command)
		}
		if err := parser.parse(append([]string{}, parser.base...)); err != nil && command != "explain" && command != "risk" {
			t.Fatalf("%s base arguments %v do not parse: %v", command, parser.base, err)
		}
		for _, flag := range spec.values {
			if spec.json == jsonViaBool && flag == "--format" {
				continue
			}
			err := parser.parse(append(append([]string{}, parser.base...), flag))
			if err == nil {
				t.Errorf("%s %s: the table says it takes a value, but the parser accepts it bare", command, flag)
			}
		}
	}
	for command := range commandArgSpecs {
		if _, ok := findCommandDoc(command); !ok {
			t.Errorf("argument spec for %q names no command", command)
		}
	}
}

func TestExitCodeMapping(t *testing.T) {
	if ExitCode(nil) != 0 || ExitCode(errors.New("boom")) != ExitError {
		t.Fatal("plain results map wrong")
	}
	wrapped := errors.Join(errors.New("context"), &ResultError{Code: ExitAmbiguous, Reason: "x"})
	if ExitCode(wrapped) != ExitAmbiguous {
		t.Fatal("wrapped result error lost its code")
	}
	if explainRepositoryError(&ResultError{Code: ExitNoMatch, Reason: "not a git repository"}).Error() != "not a git repository" {
		t.Fatal("a result reason was rewritten")
	}
}
