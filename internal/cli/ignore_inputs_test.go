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
var graphReadingCommands = [][]string{
	{"query", "--query", "KeepThing"},
	{"neighbors", "--symbol", "KeepThing"},
	{"impact", "--symbol", "KeepThing"},
	{"def", "--symbol", "KeepThing"},
	{"explain", "--input-file", "-"},
	{"file", "keep.go"},
	{"path", "--from", "KeepThing", "--to", "Helper"},
	{"entry-points"}, {"unused"}, {"cycles"},
	{"check-imports", "--from", "keep.go", "--forbid-import", "fmt"},
	{"symbols"}, {"edges"}, {"snapshot"}, {"index", "--head"},
	{"context", "--task", "KeepThing"}, {"store"}, {"health"},
	{"diff", "--base", "HEAD~1", "--head", "HEAD"},
	{"commit", "HEAD"}, {"checkpoint", "abcdef654321"},
	{"relation-diff", "--base", "HEAD~1", "--head", "HEAD"}, {"risk"},
}

// A registered flag alone does not prove that the reader uses its values.
// A missing second policy must fail even if the first one is valid.
func TestReadersRequireEveryExplicitIgnoreFile(t *testing.T) {
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	repo := newRiskScopeRepo(t, map[string]string{
		"keep.go": "package probe\nfunc KeepThing() {}\n",
		"rules":   "generated/\n",
	})
	write(t, repo, "keep.go", "package probe\nfunc KeepThing() { Helper() }\nfunc Helper() {}\n")
	git(t, repo, "commit", "-qam", "edit\n\nEntire-Checkpoint: abcdef654321")
	for _, command := range graphReadingCommands {
		t.Run(command[0], func(t *testing.T) {
			var stdout, stderr bytes.Buffer
			args := append(slices.Clone(command), "--ignore-file", "rules", "--ignore-file", "missing.ignore")
			err := Run(t.Context(), Options{
				Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
				Stdin: strings.NewReader("keep.go:2:1: undefined: KeepThing\n"), Stdout: &stdout, Stderr: &stderr,
			}, args)
			if err == nil || !strings.Contains(err.Error()+stderr.String()+stdout.String(), "missing.ignore") {
				t.Fatalf("expected missing policy error, got %v, %s, %s", err, stderr.String(), stdout.String())
			}
		})
	}
}

func TestPrivateIgnoreFilesFilterTrackedSources(t *testing.T) {
	config := t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", config)
	files := map[string]string{
		"keep.go":  "package probe\nfunc KeepThing() {}\n",
		"user.go":  "package probe\nfunc UserThing() {}\n",
		"local.go": "package probe\nfunc Zanzibar() {}\n",
	}
	repo := newRiskScopeRepo(t, files)
	for path, body := range files {
		write(t, repo, path, strings.Replace(body, "{}", "{ println(1) }", 1))
	}
	git(t, repo, "commit", "-qam", "edit")
	write(t, config, "entire/graphignore", "user.go\n")
	write(t, repo, ".git/info/graphignore", "local.go\n")
	write(t, repo, "explicit", "!user.go\nkeep.go\n")
	write(t, repo, "include", "local.go\n")
	for _, view := range [][]string{{}, {"--worktree"}} {
		args := append([]string{"symbols", "--format", "ndjson"}, view...)
		out, err := runCLIInRepo(t, repo, args...)
		if err != nil || !strings.Contains(out, "KeepThing") || strings.Contains(out, "UserThing") || strings.Contains(out, "Zanzibar") {
			t.Fatalf("%v: %v, %s", args, err, out)
		}
	}
	for _, command := range []string{"query", "neighbors", "impact", "def"} {
		flag := "--symbol"
		if command == "query" {
			flag = "--query"
		}
		lookup := []string{command, "--head", flag, "Zanzibar"}
		out := runAnswerCLIWithExit(t, repo, ExitNoMatch, lookup...)
		if strings.Contains(out, "local.go") {
			t.Errorf("%s disclosed a private exclusion: %s", command, out)
		}
		out = runAnswerCLI(t, repo, append(lookup, "--include-file", "include")...)
		if !strings.Contains(out, "local.go") {
			t.Errorf("%s did not restore local.go: %s", command, out)
		}
	}
	args := []string{"diff", "--base", "HEAD~1", "--head", "HEAD", "--json"}
	if got := diffedFiles(t, repo, args...); !slices.Equal(got, []string{"keep.go"}) {
		t.Fatalf("private rules left %v", got)
	}
	args = append(args, "--ignore-file", "explicit", "--include-file", filepath.Join(repo, "include"))
	if got := diffedFiles(t, repo, args...); !slices.Equal(got, []string{"local.go", "user.go"}) {
		t.Fatalf("explicit overrides left %v", got)
	}
}

func TestGraphReadingCommandsShareIgnoreInputs(t *testing.T) {
	for _, args := range graphReadingCommands {
		command := args[0]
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

func TestPrivateIgnoreScopedReaders(t *testing.T) {
	config := t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", config)
	repo := newRiskScopeRepo(t, map[string]string{
		"pkg/deep/private.go": "package probe\nfunc LocalHiddenItem() {}\n",
		"pkg/deep/keep.go":    "package probe\nfunc VisibleItem() {}\n",
		"pkg/deep/user.go":    "package probe\nfunc UserHiddenItem() {}\n",
		"pkg/deep/path.go":    "package probe\nfunc AnchoredItem() {}\n",
	})
	write(t, config, "entire/graphignore", "user.go\n")
	write(t, repo, ".git/info/graphignore", "private.go\n/pkg/deep/path.go\n/keep.go\n")
	scope := filepath.Join(repo, "pkg", "deep")
	write(t, scope, "extra.go", "package probe\nfunc ExtraUntracked() {}\n")
	for _, view := range [][]string{nil, {"--worktree"}} {
		args := append([]string{"symbols", "--format", "ndjson", "--no-cache"}, view...)
		for _, dir := range []string{repo, filepath.Join(repo, "pkg"), scope} {
			out, err := runCLIInRepo(t, dir, args...)
			if err != nil || !strings.Contains(out, "VisibleItem") || strings.Contains(out, "LocalHiddenItem") ||
				strings.Contains(out, "AnchoredItem") || strings.Contains(out, "UserHiddenItem") ||
				strings.Contains(out, "ExtraUntracked") != (len(view) != 0) {
				t.Fatalf("%s %v: %v, %s", dir, args, err, out)
			}
		}
	}
	// A warm scoped lookup must see a changed checkout file. Explicit paths
	// and their patterns remain relative to the selected subtree.
	args := []string{"def", "--head", "--symbol", "LocalHiddenItem"}
	runAnswerCLIWithExit(t, scope, ExitNoMatch, args...)
	write(t, repo, ".git/info/graphignore", "/pkg/deep/path.go\n")
	runAnswerCLI(t, scope, args...)
	write(t, scope, "overrides", "/private.go\n")
	write(t, scope, "restore", "/private.go\n")
	args = append(args, "--ignore-file", "overrides")
	runAnswerCLIWithExit(t, scope, ExitNoMatch, args...)
	runAnswerCLI(t, scope, append(args, "--include-file", "restore")...)
}
