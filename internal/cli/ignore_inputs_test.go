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

// TestChangeCommandsHonorIgnoreInputs: diff, commit, checkpoint and risk
// report changes only for files the same policy lets a snapshot index.
func TestChangeCommandsHonorIgnoreInputs(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"main.go":           riskScopeGo,
		"gen/gen.go":        "package gen\n\nfunc Generated() int { return 1 }\n",
		"vendor/lib/lib.go": "package lib\n\nfunc Vendored() int { return 1 }\n",
		"policy/inc":        "gen/\nvendor/\n",
		".graphignore":      "gen/\n",
	})
	write(t, repo, "main.go", strings.Replace(riskScopeGo, "return 1", "return 2", 1))
	write(t, repo, "gen/gen.go", "package gen\n\nfunc Generated() int { return 2 }\n")
	write(t, repo, "vendor/lib/lib.go", "package lib\n\nfunc Vendored() int { return 2 }\n")
	git(t, repo, "commit", "-qam", "change\n\nEntire-Checkpoint: abcdef654321")

	// .graphignore excludes gen/ and the vendored-tree rule vendor/; an include
	// file reopens both, exactly as the snapshot does.
	all := []string{"gen/gen.go", "main.go", "vendor/lib/lib.go"}
	if got := diffedFiles(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json"); !slices.Equal(got, []string{"main.go"}) {
		t.Fatalf("diff listed %v, want only main.go", got)
	}
	if got := diffedFiles(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json", "--include-file", "policy/inc"); !slices.Equal(got, all) {
		t.Fatalf("diff --include-file listed %v, want %v", got, all)
	}
	if got := diffedFiles(t, repo, "commit", "HEAD", "--json", "--include-file", "policy/inc"); !slices.Equal(got, all) {
		t.Fatalf("commit --include-file listed %v, want %v", got, all)
	}
	if got := diffedFiles(t, repo, "checkpoint", "abcdef654321", "--json", "--include-file", "policy/inc"); !slices.Equal(got, all) {
		t.Fatalf("checkpoint --include-file listed %v, want %v", got, all)
	}
	// An ignore file narrows further, after the include file reopened gen/.
	write(t, repo, "policy/main", "main.go\n")
	if got := diffedFiles(t, repo, "diff", "--base", "HEAD~1", "--head", "HEAD", "--json", "--include-file", "policy/inc", "--ignore-file", "policy/main"); !slices.Equal(got, []string{"gen/gen.go", "vendor/lib/lib.go"}) {
		t.Fatalf("diff --ignore-file listed %v, want gen/gen.go and vendor/lib/lib.go", got)
	}
	// A missing policy file fails closed, as it does for the snapshot family,
	// also on a subtree range where no policy applies at all.
	for _, args := range [][]string{
		{"diff", "--base", "HEAD~1", "--head", "HEAD", "--json", "--ignore-file", "policy/missing"},
		{"diff", "--base", "HEAD~1:gen", "--head", "HEAD:gen", "--json", "--ignore-file", "policy/missing"},
	} {
		if _, err := runCLIInRepo(t, repo, args...); err == nil {
			t.Fatalf("%v accepted a missing --ignore-file", args)
		}
	}
	// Subtree names are in no namespace the policy describes: refuse, rather
	// than silently ignore, a policy that cannot be applied.
	if _, err := runCLIInRepo(t, repo, "diff", "--base", "HEAD~1:gen", "--head", "HEAD:gen", "--json", "--include-file", "policy/inc"); err == nil {
		t.Fatal("diff applied no policy to a subtree range without saying so")
	}

	without := riskJSON(t, repo, "--base", "HEAD~1", "--head", "HEAD")
	with := riskJSON(t, repo, "--base", "HEAD~1", "--head", "HEAD", "--include-file", "policy/inc")
	if with.EntitiesChanged <= without.EntitiesChanged {
		t.Fatalf("risk --include-file saw %d changed entities, without it %d; want more with gen/ reopened",
			with.EntitiesChanged, without.EntitiesChanged)
	}
}

// TestChangeCommandPolicyPathsWithRelativeRepo: a relative --repo and a
// relative policy path name one file, not the repo joined twice.
func TestChangeCommandPolicyPathsWithRelativeRepo(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"main.go":    riskScopeGo,
		"gen/gen.go": "package gen\n\nfunc Generated() int { return 1 }\n",
		"policy/ign": "gen/\n",
	})
	commitRiskScopeChange(t, repo, map[string]string{
		"main.go":    strings.Replace(riskScopeGo, "return 1", "return 2", 1),
		"gen/gen.go": "package gen\n\nfunc Generated() int { return 2 }\n",
	})
	t.Chdir(filepath.Dir(repo))
	got := diffedFiles(t, repo, "diff", "--repo", filepath.Base(repo), "--base", "HEAD~1", "--head", "HEAD", "--json", "--ignore-file", "policy/ign")
	if !slices.Equal(got, []string{"main.go"}) {
		t.Fatalf("diff listed %v, want only main.go", got)
	}
}
