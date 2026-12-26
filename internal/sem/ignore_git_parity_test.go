package sem

import (
	"os"
	"os/exec"
	"slices"
	"strings"
	"testing"
)

// gitCheckIgnored asks `git check-ignore --no-index` which paths the given
// .gitignore content ignores. Global and system config are cut off so a
// developer's core.excludesFile cannot change the answer.
func gitCheckIgnored(t *testing.T, rules string, paths []string) map[string]bool {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	writeFile(t, repo, ".gitignore", rules)
	cmd := exec.Command("git", "check-ignore", "--no-index", "--verbose", "--non-matching", "--stdin")
	cmd.Dir = repo
	cmd.Env = append(os.Environ(), "GIT_CONFIG_GLOBAL="+os.DevNull, "GIT_CONFIG_NOSYSTEM=1")
	cmd.Stdin = strings.NewReader(strings.Join(paths, "\n") + "\n")
	// Exit status 1 only means that no path was ignored.
	out, err := cmd.Output()
	if exit, ok := err.(*exec.ExitError); err != nil && (!ok || exit.ExitCode() != 1) {
		t.Fatalf("git check-ignore: %v", err)
	}
	ignored := make(map[string]bool, len(paths))
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		// "<source>:<line>:<pattern>\t<path>"; "::\t<path>" when nothing matched.
		meta, path, ok := strings.Cut(line, "\t")
		if !ok {
			t.Fatalf("unexpected check-ignore line %q", line)
		}
		pattern := ""
		if parts := strings.SplitN(meta, ":", 3); len(parts) == 3 {
			pattern = parts[2]
		}
		ignored[path] = pattern != "" && !strings.HasPrefix(pattern, "!")
	}
	return ignored
}

// TestIgnoreNegationMatchesGitCheckIgnore holds the matcher to Git's own answer
// for a table of patterns, in particular Git's rule that a file below an
// excluded directory cannot be re-included.
func TestIgnoreNegationMatchesGitCheckIgnore(t *testing.T) {
	for _, tc := range []struct {
		rules string
		paths []string
	}{
		{"gen/\n!gen/keep.py\n", []string{"gen/keep.py", "gen/drop.py", "gen/sub/keep.py", "src/gen.py", "keep.py"}},
		{"!gen/keep.py\ngen/\n", []string{"gen/keep.py", "gen/drop.py"}},
		{"gen/*\n!gen/keep.py\n", []string{"gen/keep.py", "gen/drop.py", "gen/sub/keep.py"}},
		{"gen/**\n!gen/keep.py\n", []string{"gen/keep.py", "gen/drop.py", "gen/sub/x.py"}},
		{"gen/\n!gen/\n", []string{"gen/a.py", "gen/sub/a.py"}},
		{"*\n!keep.py\n", []string{"keep.py", "gen/keep.py"}},
		{"*\n!*/\n!*.py\n", []string{"a.py", "gen/a.py", "gen/a.txt", "a.txt"}},
		{"/build\n!build/x.py\n", []string{"build/x.py", "src/build/x.py"}},
		{"build\n!/build/x.py\n!src/build/x.py\n", []string{"build/x.py", "src/build/x.py", "build.py"}},
		{"**/tmp/\n!**/tmp/keep.py\n", []string{"a/tmp/keep.py", "tmp/keep.py", "a/tmp/b/c.py", "tmp.py"}},
		{"a/\n!a/b/\n", []string{"a/b/c.py", "a/c.py"}},
		{"a/b/\n!a/b/c/\n", []string{"a/b/c/d.py", "a/x.py"}},
		{"a/*\n!a/b/\na/b/*\n!a/b/c.py\n", []string{"a/b/c.py", "a/b/d.py", "a/x.py"}},
		{"*.py\n!keep.py\n", []string{"d/keep.py", "d/drop.py", "keep.py"}},
		{"doc/*.txt\n", []string{"doc/a.txt", "doc/sub/a.txt"}},
		{"foo/**/bar\n!foo/**/bar/keep.py\n", []string{"foo/x/y/bar/z.py", "foo/bar/keep.py", "foo/x/bar/keep.py"}},
		// A later negation re-includes what an earlier basename rule hid, at
		// every depth; the rule after the negation, or a directory rule, keeps it.
		{"secret.go\n!*\n", []string{"secret.go", "d/secret.go", "d/d/secret.go"}},
		{"!*\nsecret.go\n", []string{"secret.go", "d/secret.go", "d/d/secret.go"}},
	} {
		want := gitCheckIgnored(t, tc.rules, tc.paths)
		var matcher ignoreMatcher
		if err := matcher.loadContent(tc.rules, false, graphIgnoreOrigin()); err != nil {
			t.Fatal(err)
		}
		for _, path := range tc.paths {
			if got := matcher.Ignored(path, false); got != want[path] {
				t.Errorf("rules %q: Ignored(%q) = %v, git check-ignore says %v", tc.rules, path, got, want[path])
			}
		}
	}
}

// TestIgnoreIncludeFileStillReopensExcludedDirectory pins the one deliberate
// exception to Git's rule: an explicit include file exists to reopen what other
// rules excluded, and its own negations still exclude inside what it reopened.
func TestIgnoreIncludeFileStillReopensExcludedDirectory(t *testing.T) {
	var matcher ignoreMatcher
	if err := matcher.loadContent("gen/\nskip.py\n", false, repoIgnoreOrigin(".gitignore")); err != nil {
		t.Fatal(err)
	}
	if err := matcher.loadContent("gen/\n!gen/drop.py\n", true, callerIgnoreOrigin("include")); err != nil {
		t.Fatal(err)
	}
	for path, ignored := range map[string]bool{
		"gen/keep.py": false, "gen/sub/keep.py": false,
		"gen/drop.py": true, "gen/skip.py": true, "other/skip.py": true,
	} {
		if got := matcher.Ignored(path, false); got != ignored {
			t.Errorf("Ignored(%q) = %v, want %v", path, got, ignored)
		}
	}
}

// TestTrackedThenGitignoredListedInBothModes: Git never hides a tracked file
// for an ignore rule, so a file committed before a .gitignore line matched it
// is listed by the working-tree view exactly as by the committed tree.
func TestTrackedThenGitignoredListedInBothModes(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "gen/keep.go", "package gen\n")
	writeFile(t, repo, "gen/drop.go", "package gen\n")
	writeFile(t, repo, "src/app.go", "package src\n")
	initializeIgnorePolicyRepo(t, repo)
	writeFile(t, repo, ".gitignore", "gen/\nsrc/new.go\n")
	git(t, repo, "add", ".gitignore")
	git(t, repo, "commit", "-m", "ignore generated code")
	head := rev(t, repo, "HEAD")
	// Control: untracked files the same rules cover stay out of the listing.
	writeFile(t, repo, "gen/untracked.go", "package gen\n")
	writeFile(t, repo, "src/new.go", "package src\n")

	want := []string{"gen/drop.go", "gen/keep.go", "src/app.go"}
	worktree := listedGoFiles(t, repo, "", sourceOptions{})
	committed := listedGoFiles(t, repo, head, sourceOptions{})
	if !slices.Equal(worktree, want) || !slices.Equal(committed, want) {
		t.Fatalf("worktree listed %v and HEAD listed %v, want %v in both", worktree, committed, want)
	}
	// .graphignore is the graph's own policy and still applies to tracked files.
	writeFile(t, repo, ".graphignore", "gen/drop.go\n")
	if got := listedGoFiles(t, repo, "", sourceOptions{}); !slices.Equal(got, []string{"gen/keep.go", "src/app.go"}) {
		t.Fatalf(".graphignore no longer applies to a tracked file: listed %v", got)
	}
}

// TestIncludeFileNegationInWorktree: an include file reopening a gitignored
// directory keeps out what its own `!` lines name, and a .gitignore rule naming
// one file inside still wins over the include file's directory rule.
func TestIncludeFileNegationInWorktree(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, ".gitignore", "gen/\nskip.go\n")
	writeFile(t, repo, "src/app.go", "package src\n")
	writeFile(t, repo, "include", "gen/\n!gen/drop.go\n")
	initializeIgnorePolicyRepo(t, repo)
	writeFile(t, repo, "gen/keep.go", "package gen\n")
	writeFile(t, repo, "gen/drop.go", "package gen\n")
	writeFile(t, repo, "gen/skip.go", "package gen\n")
	got := listedGoFiles(t, repo, "", sourceOptions{includeFiles: []string{"include"}})
	if want := []string{"gen/keep.go", "src/app.go"}; !slices.Equal(got, want) {
		t.Fatalf("listed %v, want %v", got, want)
	}
}

// TestLaterNegationReopensBasenameRuleInBothModes: `secret.go` then `!*` lists
// secret.go at every depth in both views, as Git does; the reverse order hides it.
func TestLaterNegationReopensBasenameRuleInBothModes(t *testing.T) {
	for _, tc := range []struct {
		policy string
		want   []string
	}{
		{"secret.go\n!*\n", []string{"d/d/secret.go", "d/secret.go", "main.go", "secret.go"}},
		{"!*\nsecret.go\n", []string{"main.go"}},
	} {
		repo := t.TempDir()
		writeFile(t, repo, ".graphignore", tc.policy)
		for _, name := range []string{"main.go", "secret.go", "d/secret.go", "d/d/secret.go"} {
			writeFile(t, repo, name, "package p\n")
		}
		head := initializeIgnorePolicyRepo(t, repo)
		for _, revision := range []string{"", head} {
			if got := listedGoFiles(t, repo, revision, sourceOptions{}); !slices.Equal(got, tc.want) {
				t.Errorf("policy %q revision %q listed %v, want %v", tc.policy, revision, got, tc.want)
			}
		}
	}
}

func listedPaths(t *testing.T, repo, revision string, options sourceOptions) []string {
	t.Helper()
	source, err := openSource(t.Context(), repo, revision, options)
	if err != nil {
		t.Fatal(err)
	}
	defer source.close()
	return source.paths
}

// builtinSecretPaths are credential stores the built-in rules deny, at the
// root and two depths below it.
var builtinSecretPaths = func() []string {
	var paths []string
	for _, dir := range []string{"", "d/", "d/d/"} {
		for _, name := range []string{".env", ".env.local", "key.pem", "id_rsa", ".npmrc", "secrets/app.yaml"} {
			paths = append(paths, dir+name)
		}
	}
	return paths
}()

// TestBuiltinSecretRulesOutrankNegations: no `!` rule in .graphignore or
// .gitignore, root or nested, and no `!` line in an include file (which
// excludes there) reopens a built-in credential store, at any depth, in the
// working tree, at HEAD, or in a diff.
func TestBuiltinSecretRulesOutrankNegations(t *testing.T) {
	repo := t.TempDir()
	negations := "!*\n!*/\n!.env\n!.env.*\n!*.pem\n!id_rsa\n!.npmrc\n!secrets/\n!**/secrets/**\n"
	writeFile(t, repo, ".graphignore", negations)
	writeFile(t, repo, "d/.graphignore", negations)
	writeFile(t, repo, ".gitignore", negations)
	writeFile(t, repo, "d/d/.gitignore", negations)
	writeFile(t, repo, "include", "!.env\n!*.pem\n!id_rsa\n")
	writeFile(t, repo, "main.go", "package main\n")
	for _, name := range builtinSecretPaths {
		writeFile(t, repo, name, "value-1\n")
	}
	// Before git init only the filesystem walk can list the tree.
	walked := listedPaths(t, repo, "", sourceOptions{includeFiles: []string{"include"}})
	for _, name := range builtinSecretPaths {
		if slices.Contains(walked, name) {
			t.Errorf("filesystem walk: negation reopened built-in secret %s", name)
		}
	}
	head := initializeIgnorePolicyRepo(t, repo)
	for _, name := range append([]string{"main.go"}, builtinSecretPaths...) {
		writeFile(t, repo, name, "value-2\n")
	}
	git(t, repo, "commit", "-qam", "change")
	next := rev(t, repo, "HEAD")

	for _, options := range []sourceOptions{{}, {includeFiles: []string{"include"}}} {
		for _, revision := range []string{"", head, next} {
			listed := listedPaths(t, repo, revision, options)
			if !slices.Contains(listed, "main.go") {
				t.Fatalf("revision %q: control main.go missing from %v", revision, listed)
			}
			for _, name := range builtinSecretPaths {
				if slices.Contains(listed, name) {
					t.Errorf("revision %q include %v: negation reopened built-in secret %s", revision, options.includeFiles, name)
				}
			}
		}
	}
	for _, includes := range [][]string{nil, {"include"}} {
		result, err := AnalyzeGitRangeWithOptions(t.Context(), repo, head, next, nil, AnalyzeOptions{IncludeFiles: includes})
		if err != nil {
			t.Fatal(err)
		}
		for _, file := range result.Files {
			if slices.Contains(builtinSecretPaths, file.Path) {
				t.Errorf("diff include %v reported built-in secret %s", includes, file.Path)
			}
		}
	}
}
