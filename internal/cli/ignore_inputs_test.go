package cli

import (
	"bytes"
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// graphReadingCommands read a repository's graph, so each takes the same
// --ignore-file/--include-file inputs: an index built with a policy is only
// what a later command reads when that command can name the same policy.
// snapshot-query is absent on purpose: it reads an exported snapshot file,
// whose policy was fixed when it was exported, not a repository.
var graphReadingCommands = []string{
	"query", "neighbors", "impact", "def", "explain",
	"symbols", "edges", "snapshot", "index", "context", "store", "health",
	"diff", "commit", "checkpoint", "risk",
}

func TestGraphReadingCommandsShareIgnoreInputs(t *testing.T) {
	for _, command := range graphReadingCommands {
		var stdout, stderr bytes.Buffer
		if err := Run(t.Context(), Options{Stdout: &stdout, Stderr: &stderr}, []string{command, "--help"}); err != nil {
			t.Fatalf("%s --help: %v", command, err)
		}
		spec, ok := commandArgSpecs[command]
		if !ok {
			t.Fatalf("%s has no argument spec", command)
		}
		for _, flag := range policyFlags {
			if !strings.Contains(stdout.String(), flag) {
				t.Errorf("%s --help does not document %s", command, flag)
			}
			if !slices.Contains(spec.values, flag) || !slices.Contains(spec.repeatable, flag) {
				t.Errorf("%s does not take %s as a repeatable value flag", command, flag)
			}
		}
	}
}

func diffedFiles(t *testing.T, repo string, args ...string) []string {
	t.Helper()
	out, err := runCLIInRepo(t, repo, args...)
	if err != nil {
		t.Fatalf("%v: %v", args, err)
	}
	var result sem.Result
	if err := json.Unmarshal([]byte(out), &result); err != nil {
		t.Fatalf("%v JSON: %v\n%s", args, err, out)
	}
	var files []string
	for _, file := range result.Files {
		files = append(files, file.Path)
	}
	slices.Sort(files)
	return files
}

// TestChangeCommandsHonorIgnoreInputs: diff, commit and risk report changes
// only for files the same policy lets a snapshot index.
func TestChangeCommandsHonorIgnoreInputs(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"main.go":      riskScopeGo,
		"gen/gen.go":   "package gen\n\nfunc Generated() int { return 1 }\n",
		"policy/ign":   "gen/\n",
		"policy/inc":   "gen/\n",
		".graphignore": "gen/\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{
		"main.go":    strings.Replace(riskScopeGo, "return 1", "return 2", 1),
		"gen/gen.go": "package gen\n\nfunc Generated() int { return 2 }\n",
	})

	// .graphignore alone excludes gen/; an include file reopens it.
	if got := diffedFiles(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json"); !slices.Equal(got, []string{"main.go"}) {
		t.Fatalf("diff listed %v, want only main.go", got)
	}
	if got := diffedFiles(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json", "--include-file", "policy/inc"); !slices.Equal(got, []string{"gen/gen.go", "main.go"}) {
		t.Fatalf("diff --include-file listed %v, want gen/gen.go and main.go", got)
	}
	if got := diffedFiles(t, repo, "commit", "HEAD", "--json", "--include-file", "policy/inc"); !slices.Equal(got, []string{"gen/gen.go", "main.go"}) {
		t.Fatalf("commit --include-file listed %v, want gen/gen.go and main.go", got)
	}
	// An ignore file narrows further, after the include file reopened gen/.
	write(t, repo, "policy/main", "main.go\n")
	if got := diffedFiles(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json", "--include-file", "policy/inc", "--ignore-file", "policy/main"); !slices.Equal(got, []string{"gen/gen.go"}) {
		t.Fatalf("diff --ignore-file listed %v, want only gen/gen.go", got)
	}
	// A missing policy file fails closed, as it does for the snapshot family.
	if _, err := runCLIInRepo(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json", "--ignore-file", "policy/missing"); err == nil {
		t.Fatal("diff accepted a missing --ignore-file")
	}

	without := riskJSON(t, repo, "--base", "HEAD~1", "--head", "HEAD")
	with := riskJSON(t, repo, "--base", "HEAD~1", "--head", "HEAD", "--include-file", "policy/inc")
	if with.EntitiesChanged <= without.EntitiesChanged {
		t.Fatalf("risk --include-file saw %d changed entities, without it %d; want more with gen/ reopened",
			with.EntitiesChanged, without.EntitiesChanged)
	}
}
