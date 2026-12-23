package sem

import (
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
	for _, tc := range []struct {
		name        string
		policies    map[string]string
		files, want []string
	}{
		{"glob", map[string]string{".graphignore": "gen[0-3].go\nfile[!x].go\n\\!literal.go\n\\#hash.go\nfoo\\[bar\\].go\n"},
			[]string{"gen2.go", "gen4.go", "dir/filea.go", "dir/filex.go", "!literal.go", "#hash.go", "foo[bar].go"}, []string{"dir/filex.go", "gen4.go"}},
		{"nested git negation", map[string]string{".gitignore": "*.go\n", "pkg/.gitignore": "!kept.go\n"}, []string{"pkg/kept.go"}, []string{"pkg/kept.go"}},
		{"nested graph", map[string]string{".graphignore": "*.gen.go\n", "pkg/.graphignore": "/drop.go\n!keep.gen.go\n", "pkg/lib/.graphignore": "keep.gen.go\n"}, []string{"drop.go", "pkg/drop.go", "pkg/lib/drop.go", "keep.gen.go", "pkg/keep.gen.go", "pkg/lib/keep.gen.go"}, []string{"drop.go", "pkg/keep.gen.go", "pkg/lib/drop.go"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			for name, value := range tc.policies {
				writeFile(t, repo, name, value)
			}
			for _, name := range tc.files {
				writeFile(t, repo, name, "package p\n")
			}
			head := initializeIgnorePolicyRepo(t, repo)
			for _, revision := range []string{"", head} {
				if got := listedGoFiles(t, repo, revision, sourceOptions{}); !slices.Equal(got, tc.want) {
					t.Errorf("revision %q listed %v, want %v", revision, got, tc.want)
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
		rule, ok := parseIgnoreRule(tc.pattern, false, graphIgnoreOrigin())
		if !ok || !rule.matchesCandidate(tc.match) || rule.matchesCandidate(tc.miss) {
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
		rule, ok := parseIgnoreRule("!"+pattern+"/keep.go", false, graphIgnoreOrigin())
		if !ok || !rule.mayMatchDescendant(dir) {
			t.Errorf("failed to reopen %q", dir)
		}
		if got, ok := negationPathScope(rule, "pkg"); !ok || got != "pkg/"+dir+"/keep.go" {
			t.Errorf("scope %q, %v", got, ok)
		}
	}
}
