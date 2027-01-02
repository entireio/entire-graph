package sem

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func listedGoFiles(t *testing.T, repo, revision string, options sourceOptions) []string {
	t.Helper()
	source, err := openSource(t.Context(), repo, revision, options)
	if err != nil {
		t.Fatal(err)
	}
	defer source.close()
	var files []string
	for _, name := range source.paths {
		if filepath.Ext(name) == ".go" {
			files = append(files, name)
		}
	}
	return files
}

func TestIgnoreModes(t *testing.T) {
	// The standalone Rust inventory consumes the same cases.
	data, err := os.ReadFile("testdata/ignore_modes.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Name        string
		Policies    map[string]string
		Files, Want []string
	}
	if err := json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	for _, tc := range cases {
		t.Run(tc.Name, func(t *testing.T) {
			repo := t.TempDir()
			for name, value := range tc.Policies {
				writeFile(t, repo, name, value)
			}
			for _, name := range tc.Files {
				writeFile(t, repo, name, "package p\n")
			}
			// Before git init, only the filesystem walk can discover this tree.
			if got := listedGoFiles(t, repo, "", sourceOptions{}); !slices.Equal(got, tc.Want) {
				t.Errorf("filesystem walk listed %v, want %v", got, tc.Want)
			}
			head := initializeIgnorePolicyRepo(t, repo)
			for _, revision := range []string{"", head} {
				if got := listedGoFiles(t, repo, revision, sourceOptions{}); !slices.Equal(got, tc.Want) {
					t.Errorf("revision %q listed %v, want %v", revision, got, tc.Want)
				}
			}
		})
	}
}

func TestIgnoreExplicitUntrackedRoot(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, ".gitignore", "projects/\n")
	initializeIgnorePolicyRepo(t, repo)
	root := filepath.Join(repo, "projects", "demo[1]")
	writeFile(t, root, ".gitignore", "drop.go\n")
	writeFile(t, root, "drop.go", "package drop\n")
	writeFile(t, root, "pkg/.graphignore", "gone.go\n")
	writeFile(t, root, "pkg/gone.go", "package gone\n")
	writeFile(t, root, "pkg/keep.go", "package p\n")
	if got := listedGoFiles(t, root, "", sourceOptions{}); !slices.Equal(got, []string{"pkg/keep.go"}) {
		t.Errorf("explicit root listed %v", got)
	}
	if got := listedGoFiles(t, repo, "", sourceOptions{}); len(got) > 0 {
		t.Errorf("outer root exposed %v", got)
	}
}

func TestGraphIgnoreEscapesAndClasses(t *testing.T) {
	for _, tc := range []struct{ pattern, match, miss string }{
		{"end[a-z]", "endc", "end0"},
		{"a[!0-9]b", "aéb", "a1b"},
		{"a[.-0]b", "a.b", "a/b"},
		{"x\\*\\?.go", "x*?.go", "x01.go"},
		{"trailing\\ ", "trailing ", "trailing"},
		{"[broken", "[broken", "b"},
		{"[z-a]", "[z-a]", "a"},
	} {
		rule, err := parseIgnoreRule(tc.pattern, false, graphIgnoreOrigin())
		if err != nil || rule.expression == nil || !rule.matchesCandidate(tc.match) || rule.matchesCandidate(tc.miss) {
			t.Errorf("pattern %q should match %q and exclude %q", tc.pattern, tc.match, tc.miss)
		}
	}
}

func TestNestedGraphIgnorePolicy(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, ".graphignore", "*.gen.go\n")
	writeFile(t, repo, "pkg/.graphignore", "!keep.gen.go\n!*.env\n/drop.go\n")
	writeFile(t, repo, "pkg/keep.gen.go", "package p\n")
	writeFile(t, repo, "pkg/drop.go", "package p\n")
	writeFile(t, repo, "pkg/.env", "SECRET\n")
	writeFile(t, repo, "include", "pkg/drop.go\n")
	head := initializeIgnorePolicyRepo(t, repo)
	for _, revision := range []string{"", head} {
		s, err := openSource(t.Context(), repo, revision, sourceOptions{trackRepoIgnored: true})
		if err != nil {
			t.Fatal(err)
		}
		s.close()
		if !s.ignores.Ignored("pkg/drop.go", false) || s.ignores.Ignored("pkg/keep.gen.go", false) {
			t.Fatalf("revision %q: search matcher disagrees with nested policy", revision)
		}
		if slices.Contains(s.paths, "pkg/.env") || !slices.Contains(s.paths, "pkg/keep.gen.go") || slices.Contains(s.paths, "pkg/drop.go") {
			t.Fatalf("revision %q paths %v", revision, s.paths)
		}
		if s.repoIgnored == nil || len(s.repoIgnored.Sample) != 1 || s.repoIgnored.Sample[0].Source != "pkg/.graphignore" {
			t.Fatalf("revision %q exclusions %#v", revision, s.repoIgnored)
		}
		got := listedGoFiles(t, repo, revision, sourceOptions{includeFiles: []string{"include"}})
		if !slices.Equal(got, []string{"pkg/drop.go", "pkg/keep.gen.go"}) {
			t.Fatalf("caller include: %v", got)
		}
	}
	policy, err := ResolveSearchReplayPolicy(t.Context(), repo, SearchOptions{})
	if err != nil {
		t.Fatal(err)
	}
	if !policy.AllowsReplayPaths([]string{"pkg/keep.gen.go"}) || policy.AllowsReplayPaths([]string{"pkg/drop.go"}) {
		t.Fatal("replay disagrees with nested policy")
	}
	writeFile(t, repo, "pkg/.graphignore", "keep.gen.go\n")
	if got := listedGoFiles(t, repo, head, sourceOptions{}); !slices.Equal(got, []string{"pkg/keep.gen.go"}) {
		t.Errorf("committed policy: %v", got)
	}
	if got := listedGoFiles(t, repo, "", sourceOptions{}); !slices.Equal(got, []string{"pkg/drop.go"}) {
		t.Errorf("worktree policy: %v", got)
	}
}

func TestIgnoreEscapedDescendant(t *testing.T) {
	for pattern, dir := range map[string]string{`foo\[bar\]`: "foo[bar]", `a\*b\?`: "a*b?", `a\\b`: `a\b`} {
		rule, err := parseIgnoreRule("!"+pattern+"/keep.go", false, graphIgnoreOrigin())
		if err != nil || rule.expression == nil || !rule.mayMatchDescendant(dir) {
			t.Errorf("failed to reopen %q", dir)
		}
		if got, ok := negationPathScope(rule, "pkg"); !ok || got != "pkg/"+dir+"/keep.go" {
			t.Errorf("scope %q, %v", got, ok)
		}
	}
}

func TestSearchReplayAncestorPolicies(t *testing.T) {
	dirs, ok := searchReplayAncestorDirs([]string{"pkg/lib/a.go", "pkg/lib/b.go", "top.go"})
	if !ok || len(dirs) != 2 {
		t.Fatalf("ancestor directories = %v, ok = %v", dirs, ok)
	}
	selected := []string{"pkg/.gitignore", "pkg/.graphignore", "pkg/lib/.graphignore", "pkg/lib2/.graphignore", "other/.gitignore"}
	if got := selectedSearchReplayAncestorIgnores(dirs, selected); !slices.Equal(got, selected[:3]) {
		t.Fatalf("ancestor policies = %v", got)
	}
}

func TestIgnoreIndexedAncestorPrecedence(t *testing.T) {
	matcher := ignoreMatcher{}
	if err := matcher.loadContent("*.go\n", false, repoIgnoreOrigin(".gitignore")); err != nil {
		t.Fatal(err)
	}
	rules := newNestedIgnoreRules(matcher)
	for _, policy := range []struct{ path, body string }{
		{"pkg/lib/.graphignore", "!keep.go\n"},
		{"pkg/.graphignore", "lib/\n"},
		{"pkg/.gitignore", "!*.go\n"},
		{"pkg2/.graphignore", "keep.go\n"},
	} {
		if err := rules.addFile(policy.path, policy.body); err != nil {
			t.Fatal(err)
		}
	}
	matcher.nested = rules.byDir
	// pkg/.graphignore excludes lib/, so, as in Git, the deeper negation cannot
	// re-include pkg/lib/keep.go.
	for name, ignored := range map[string]bool{
		"pkg/lib/keep.go": true, "pkg/lib/drop.go": true,
		"pkg/keep.go": false, "pkg2/keep.go": true, "pkg3/keep.go": true,
	} {
		if got := matcher.Ignored(name, false); got != ignored {
			t.Errorf("Ignored(%q) = %v, want %v", name, got, ignored)
		}
	}
}

func TestNestedPolicySweepChargedOnce(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "hidden/a/b/c/.graphignore", "!keep.go\n")
	g := newGitDirExcluder(t.Context(), repo)
	if !g.observePrunedSubtree("hidden") {
		t.Fatal("missed deeper policy")
	}
	dirs, entries := g.sweepDirectories, g.directoryEntriesRead
	if !g.observePrunedSubtree("hidden/a") || !g.observePrunedSubtree("hidden/a/b") || g.observePrunedSubtree("hidden/a/b/c") {
		t.Fatal("wrong cached policy scope")
	}
	if dirs != g.sweepDirectories || entries != g.directoryEntriesRead {
		t.Fatal("charged a second sweep")
	}
}

func TestNestedGraphNegationRespectsGitInWalk(t *testing.T) {
	for _, policy := range []string{".gitignore", "pkg/.gitignore"} {
		repo := t.TempDir()
		writeFile(t, repo, policy, "private.go\nhidden/\n")
		writeFile(t, repo, "pkg/.graphignore", "!private.go\n")
		writeFile(t, repo, "pkg/hidden/sub/.graphignore", "!mine.go\n")
		for _, file := range []string{"pkg/private.go", "pkg/hidden/sub/mine.go", "pkg/public.go"} {
			writeFile(t, repo, file, "package p\n")
		}
		if got := listedGoFiles(t, repo, "", sourceOptions{}); !slices.Equal(got, []string{"pkg/public.go"}) {
			t.Fatalf("%s exposed %v", policy, got)
		}
	}
}

func TestNestedPolicyCannotOverrideCallerExclusion(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "exclude", "hidden/\n")
	writeFile(t, repo, "hidden/sub/.graphignore", "!keep.go\n")
	writeFile(t, repo, "hidden/sub/keep.go", "package p\n")
	writeFile(t, repo, "main.go", "package p\n")
	check := func(rev string) {
		t.Helper()
		got := listedGoFiles(t, repo, rev, sourceOptions{ignoreFiles: []string{"exclude"}})
		if !slices.Equal(got, []string{"main.go"}) {
			t.Fatalf("caller exclusion at %q: %v", rev, got)
		}
	}
	check("")
	head := initializeIgnorePolicyRepo(t, repo)
	check("")
	check(head)
}
