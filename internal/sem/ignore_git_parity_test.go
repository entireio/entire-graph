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
