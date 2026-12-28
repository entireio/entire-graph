package sem

import (
	"context"
	"errors"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/identity"
	"github.com/entireio/entire-graph/internal/testenv"
)

// identityTestRepo is a committed repository holding the given files.
func identityTestRepo(t *testing.T, files map[string]string) string {
	t.Helper()
	repo := testenv.FixtureDir(t)
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	for path, content := range files {
		write(t, repo, path, content)
	}
	ancestorTestCommit(t, repo, "initial")
	return repo
}

const (
	identityTestGo     = "package app\n\nfunc Alpha() int { return Beta() }\n\nfunc Beta() int { return 1 }\n"
	identityTestPython = "def greet():\n    return 1\n\n\ndef run():\n    return greet()\n"
)

type identityIndexRun struct {
	header SnapshotHeader
	hit    bool
	reused int
	misses map[string]string
}

func identityIndex(t *testing.T, repo, cacheDir string) identityIndexRun {
	t.Helper()
	return identityIndexAs(t, repo, cacheDir, "identity-test")
}

// identityIndexAs indexes as a host whose provider version is version.
func identityIndexAs(t *testing.T, repo, cacheDir, version string) identityIndexRun {
	t.Helper()
	var reused int
	var misses []IndexMiss
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused, IndexMisses: &misses}
	header, hit, err := PreindexProviderSummary(t.Context(), repo, version, opts, cacheDir)
	if err != nil {
		t.Fatal(err)
	}
	run := identityIndexRun{header: header, hit: hit, reused: reused, misses: map[string]string{}}
	for _, miss := range misses {
		run.misses[miss.Path] = miss.Reason
	}
	if header.IdentityRevision != IdentityRevision() {
		t.Fatalf("served header identity_revision %q, this build's is %q", header.IdentityRevision, IdentityRevision())
	}
	return run
}

// bumped returns the current revisions with each named language's revision
// (or "core") raised by one digit.
func bumped(names ...string) identity.Revisions {
	r := identity.Current()
	for _, name := range names {
		if name == "core" {
			r.Core += "0"
			continue
		}
		r.Languages[name] += "0"
	}
	return r
}

// TestLanguageRevisionBumpKeepsOtherLanguagesCaches is the scoped
// invalidation of trail #3653: bumping one language's revision discards only
// what that language produced. Cached extractions of the other languages in
// the same repository are reused, and a repository without that language
// keeps its snapshot (and serves it under the new identity revision).
func TestLanguageRevisionBumpKeepsOtherLanguagesCaches(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	cacheDir := t.TempDir()
	mixed := identityTestRepo(t, map[string]string{"app.go": identityTestGo, "app.py": identityTestPython})
	goOnly := identityTestRepo(t, map[string]string{"app.go": identityTestGo, "README.md": "# Notes\n"})

	if run := identityIndex(t, mixed, cacheDir); run.hit {
		t.Fatal("first index of the mixed repository hit")
	}
	if run := identityIndex(t, goOnly, cacheDir); run.hit {
		t.Fatal("first index of the Go repository hit")
	}
	if run := identityIndex(t, mixed, cacheDir); !run.hit {
		t.Fatal("control: the mixed repository did not hit its own snapshot")
	}
	before := IdentityRevision()

	restore := identity.SetForTest(bumped("Python"))
	defer restore()
	if IdentityRevision() == before {
		t.Fatal("bumping Python did not change identity_revision")
	}
	run := identityIndex(t, mixed, cacheDir)
	if run.hit {
		t.Fatal("a Python bump served the mixed repository's old snapshot")
	}
	if run.reused != 1 || run.misses["app.py"] != "language identity revision changed" || run.misses["app.go"] != "" {
		t.Fatalf("after a Python bump: reused=%d misses=%v, want app.go reused and app.py re-extracted", run.reused, run.misses)
	}
	if run := identityIndex(t, goOnly, cacheDir); !run.hit {
		t.Fatal("a Python bump discarded the snapshot of a repository without Python")
	}

	// The same holds for the language that is present. Python stays at its
	// bumped revision: the pack now holds Python frames of that revision.
	restore()
	restore = identity.SetForTest(bumped("Python", "Go"))
	if run := identityIndex(t, goOnly, cacheDir); run.hit || run.reused != 1 || run.misses["app.go"] != "language identity revision changed" || run.misses["README.md"] != "" {
		t.Fatalf("after a Go bump the Go repository: hit=%v reused=%d misses=%v", run.hit, run.reused, run.misses)
	}
	run = identityIndex(t, mixed, cacheDir)
	if run.hit || run.reused != 1 || run.misses["app.go"] != "language identity revision changed" || run.misses["app.py"] != "" {
		t.Fatalf("after a Go bump the mixed repository: hit=%v reused=%d misses=%v", run.hit, run.reused, run.misses)
	}

	// The provider records key follows the same rule.
	restore()
	key := func(repo string) string {
		t.Helper()
		abs, _ := filepath.Abs(repo)
		tree := ancestorTestRev(t, repo, "HEAD^{tree}")
		commit := ancestorTestRev(t, repo, "HEAD")
		value, err := providerRecordsKey(abs, repoKey(t.Context(), abs), "identity-test", commit, tree, "snapshot", ProviderSnapshotOptions{Profile: ProfileFull}, t.Context())
		if err != nil {
			t.Fatal(err)
		}
		return value
	}
	goKey, mixedKey := key(goOnly), key(mixed)
	restore = identity.SetForTest(bumped("Python"))
	if key(goOnly) != goKey || key(mixed) == mixedKey {
		t.Fatal("a Python bump must move the records key of the mixed repository only")
	}
	restore()
	restore = identity.SetForTest(bumped("core"))
	if key(goOnly) == goKey || key(mixed) == mixedKey {
		t.Fatal("a core bump must move the records key of every repository")
	}
	restore()
}

// TestIdentityRevisionChangeNeverServesAnotherBuildsCache upgrades a
// populated cache directory: an entry written under one set of revisions is
// never served to a build with another (a core bump, a language bump, a
// rollback to the earlier build) or to the frozen Go engine, nor the reverse.
// It also places the directories the build before per-language revisions
// wrote (one global revision, 60) and proves they are not read.
func TestIdentityRevisionChangeNeverServesAnotherBuildsCache(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	cacheDir := t.TempDir()
	repo := identityTestRepo(t, map[string]string{"app.go": identityTestGo, "app.py": identityTestPython})
	if run := identityIndex(t, repo, cacheDir); run.hit {
		t.Fatal("first index hit")
	}

	// The layout of the build before this change: version directories named
	// after the one global revision. Move this build's entries there, so the
	// cache holds a complete index of this very tree under the earlier names.
	for _, move := range [][3]string{
		{"search", searchSnapshotCacheVersion(), "search-snapshot-v59-60"},
		{"extraction", extractionVersion(), "v2-60"},
	} {
		from := filepath.Join(cacheDir, move[0], move[1])
		if _, err := os.Stat(from); err != nil {
			t.Fatalf("expected %s: %v", from, err)
		}
		if err := os.Rename(from, filepath.Join(cacheDir, move[0], move[2])); err != nil {
			t.Fatal(err)
		}
	}
	if run := identityIndex(t, repo, cacheDir); run.hit || run.reused != 0 {
		t.Fatalf("an entry under the earlier global revision was served: hit=%v reused=%d", run.hit, run.reused)
	}
	for _, old := range []string{filepath.Join("search", "search-snapshot-v59-60"), filepath.Join("extraction", "v2-60")} {
		if _, err := os.Stat(filepath.Join(cacheDir, old)); err != nil {
			t.Fatalf("the earlier build's directory %s must stay for a rollback: %v", old, err)
		}
	}

	for _, change := range []struct {
		name      string
		revisions identity.Revisions
		reused    int
	}{
		// A core bump moves every directory: nothing is reused.
		{"core bump", bumped("core"), 0},
		// A language bump keeps the other language's frames only.
		{"Python bump", bumped("Python"), 1},
	} {
		t.Run(change.name, func(t *testing.T) {
			restore := identity.SetForTest(change.revisions)
			run := identityIndex(t, repo, cacheDir)
			if run.hit {
				t.Fatal("upgraded build was served the earlier build's snapshot")
			}
			if change.reused == 0 && run.reused != 0 {
				t.Fatalf("core bump reused %d cached files", run.reused)
			}
			if change.reused != 0 && (len(run.misses) != 1 || run.misses["app.py"] != "language identity revision changed") {
				t.Fatalf("Python bump misses %v, want only app.py", run.misses)
			}
			// The upgraded build indexes a new commit first; the earlier
			// build (rolled back) must not be served that entry.
			write(t, repo, "extra_"+strings.ReplaceAll(change.name, " ", "_")+".go", "package app\n\nfunc Gamma() int { return 3 }\n")
			ancestorTestCommit(t, repo, change.name)
			if run := identityIndex(t, repo, cacheDir); run.hit {
				t.Fatal("control: the upgraded build missed its fresh index")
			}
			restore()
			run = identityIndex(t, repo, cacheDir)
			if run.hit {
				t.Fatal("rolled back: the earlier build was served the upgraded build's snapshot")
			}
			if change.reused == 0 {
				// Core bump: the upgrade wrote another pack directory, so the
				// rolled-back build finds its own pack untouched.
				if run.misses["app.py"] != "" || run.misses["app.go"] != "" {
					t.Fatalf("rolled back after a core bump: own frames not reused: %v", run.misses)
				}
			} else if run.misses["app.py"] != "language identity revision changed" || run.misses["app.go"] != "" {
				// Language bump: the shared pack now holds Python frames of the
				// upgraded revision, which the earlier build must not take.
				t.Fatalf("rolled back after a Python bump: misses %v", run.misses)
			}
			if run := identityIndex(t, repo, cacheDir); !run.hit {
				t.Fatal("control: the rolled-back build missed its own fresh index")
			}
		})
	}

	// The frozen Go engine never reads what the Rust engine wrote, nor the reverse.
	write(t, repo, "engine.go", "package app\n\nfunc Delta() int { return 4 }\n")
	ancestorTestCommit(t, repo, "engine switch")
	if run := identityIndex(t, repo, cacheDir); run.hit {
		t.Fatal("Rust engine: unexpected hit on a new commit")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	run := identityIndex(t, repo, cacheDir)
	if run.hit {
		t.Fatal("rollback to the Go engine was served the Rust engine's snapshot")
	}
	reasons := map[string]bool{}
	for _, reason := range run.misses {
		reasons[reason] = true
	}
	if len(reasons) != 1 || !reasons["rollback engine"] {
		t.Fatalf("Go engine misses %v, want only rollback engine", run.misses)
	}
	if run := identityIndex(t, repo, cacheDir); !run.hit {
		t.Fatal("control: the Go engine missed its own snapshot")
	}
	write(t, repo, "engine2.go", "package app\n\nfunc Epsilon() int { return 5 }\n")
	ancestorTestCommit(t, repo, "engine switch back")
	if run := identityIndex(t, repo, cacheDir); run.hit {
		t.Fatal("Go engine: unexpected hit on a new commit")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	if run := identityIndex(t, repo, cacheDir); run.hit {
		t.Fatal("the Rust engine was served the Go engine's snapshot")
	}
}

// TestTreeKeyLanguagesCoverEverySnapshotLanguage checks the key's language
// set against what the engine actually reports for content-routed and
// extensionless files: a C header read as C++ or Objective-C, a shebang
// script, a Rakefile.
func TestTreeKeyLanguagesCoverEverySnapshotLanguage(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := identityTestRepo(t, map[string]string{
		"cpp.h":    "namespace n { class Box { public: int v; }; }\n",
		"objc.h":   "@interface Box : NSObject\n@end\n",
		"twice.m":  "function y = twice(x)\ny = 2 * x;\nend\n",
		"tool":     "#!/usr/bin/env python3\ndef main():\n    return 1\n",
		"run":      "#!/bin/sh\nhello() { echo hi; }\n",
		"Rakefile": "task :build do\n  puts 'x'\nend\n",
		"Gemfile":  "source 'https://example.com'\n",
	})
	cacheDir := t.TempDir()
	run := identityIndex(t, repo, cacheDir)
	tree := ancestorTestRev(t, repo, "HEAD^{tree}")
	covered, err := treeKeyLanguages(t.Context(), repo, tree)
	if err != nil {
		t.Fatal(err)
	}
	var missing []string
	for _, language := range run.header.Languages {
		if _, own := identity.Language(language); own && !covered[language] {
			missing = append(missing, language)
		}
	}
	sort.Strings(missing)
	if len(missing) > 0 {
		t.Fatalf("snapshot languages %v are missing from the key set %v", missing, covered)
	}
	if err := refuseUncoveredLanguages(tree, run.header.Languages); err != nil {
		t.Fatal(err)
	}
	if again := identityIndex(t, repo, cacheDir); !again.hit {
		t.Fatal("the snapshot was not cached")
	}
	if err := refuseUncoveredLanguages(tree, []string{"Go", "Haskell"}); err == nil {
		t.Fatal("a language outside the key set was accepted for caching")
	}
}

// TestEmbeddedLanguageBumpMovesHostFiles covers files whose extraction runs
// another language's extractor: a component's script block is read by the
// TypeScript extractor and a Razor view's code by the C# one. A bump of the
// embedded language must re-extract those files and move the key of a tree
// that holds them, although the tree has no file of that language. A Go file
// is the control that keeps its frames.
func TestEmbeddedLanguageBumpMovesHostFiles(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := identityTestRepo(t, map[string]string{
		"App.vue":           "<template><p>{{ total() }}</p></template>\n<script lang=\"ts\">\nexport function total(): number { return 1 }\n</script>\n",
		"Views/Home.cshtml": "@{ var title = Title(); }\n<h1>@title</h1>\n@functions { string Title() { return \"x\"; } }\n",
		"Meter.mm":          "class Dial {};\n@implementation Meter\n- (int)read { return 1; }\n@end\n",
		"app.go":            identityTestGo,
	})
	tree := ancestorTestRev(t, repo, "HEAD^{tree}")
	covered, err := treeKeyLanguages(t.Context(), repo, tree)
	if err != nil {
		t.Fatal(err)
	}
	for _, language := range []string{"Vue", "TypeScript", "JavaScript", "Razor", "C#", "Objective-C++", "C++", "Objective-C", "Go"} {
		if !covered[language] {
			t.Fatalf("key set %v lacks %s", covered, language)
		}
	}
	if err := refuseUncoveredLanguages(tree, []string{"Vue"}); err != nil {
		t.Fatal(err)
	}

	cacheDir := t.TempDir()
	if run := identityIndex(t, repo, cacheDir); run.hit {
		t.Fatal("first index hit")
	}
	if run := identityIndex(t, repo, cacheDir); !run.hit {
		t.Fatal("control: the repository did not hit its own snapshot")
	}
	for _, change := range []struct{ language, host string }{
		{"TypeScript", "App.vue"}, {"C#", "Views/Home.cshtml"},
		{"C++", "Meter.mm"}, {"Objective-C", "Meter.mm"}, {"Objective-C++", "Meter.mm"},
	} {
		goRevision := fileIdentityRevision("Go")
		restore := identity.SetForTest(bumped(change.language))
		if fileIdentityRevision("Go") != goRevision {
			t.Fatalf("a %s bump changed the Go file revision term", change.language)
		}
		run := identityIndex(t, repo, cacheDir)
		restore()
		if run.hit {
			t.Fatalf("a %s bump served the snapshot of a tree holding %s", change.language, change.host)
		}
		if run.misses[change.host] != "language identity revision changed" || run.misses["app.go"] != "" {
			t.Fatalf("after a %s bump: misses=%v, want %s re-extracted and app.go reused", change.language, run.misses, change.host)
		}
	}
}

// TestRefuseUncoveredLanguagesChecksEmbeddedLanguages proves the guard rejects
// a snapshot holding a host language whose embedded language the key set
// does not list.
func TestRefuseUncoveredLanguagesChecksEmbeddedLanguages(t *testing.T) {
	tree := "refuse-embedded-test-tree"
	keyLanguagesByTree.Store(tree, map[string]bool{"Vue": true, "JavaScript": true})
	defer keyLanguagesByTree.Delete(tree)
	if err := refuseUncoveredLanguages(tree, []string{"Vue"}); err == nil || !strings.Contains(err.Error(), "TypeScript") {
		t.Fatalf("a Vue snapshot keyed without TypeScript was accepted: %v", err)
	}
}

// TestRestampProviderRecordsIdentityRevision rewrites only the header line's
// field and leaves the stored stream unchanged.
func TestRestampProviderRecordsIdentityRevision(t *testing.T) {
	stored := []byte("{\"identity_revision\":\"1-a\",\"repo_root\":\".\"}\n{\"kind\":\"symbol\",\"identity_revision\":\"1-a\"}\n")
	original := append([]byte(nil), stored...)
	got, ok := restampProviderRecordsIdentityRevision(stored, "1-a", "2-b")
	if !ok {
		t.Fatal("restamp refused a header holding the recorded revision once")
	}
	want := "{\"identity_revision\":\"2-b\",\"repo_root\":\".\"}\n{\"kind\":\"symbol\",\"identity_revision\":\"1-a\"}\n"
	if string(got) != want {
		t.Fatalf("restamped %q, want %q", got, want)
	}
	if string(stored) != string(original) {
		t.Fatal("restamp modified the stored stream")
	}
	if _, ok := restampProviderRecordsIdentityRevision([]byte("{\"identity_revision\":\"1-a\"}"), "1-a", "2-b"); ok {
		t.Fatal("a stream without a header line was restamped")
	}
}

func TestRestampProviderRecordsRepoRoot(t *testing.T) {
	stored := []byte("{\"repo_root\":\"/src/a\",\"tree\":\"t\"}\n{\"kind\":\"symbol\",\"repo_root\":\"/src/a\"}\n")
	original := append([]byte(nil), stored...)
	got, ok := restampProviderRecordsRepoRoot(stored, "/src/a", "/src/b")
	if !ok {
		t.Fatal("restamp refused a header holding the recorded root once")
	}
	want := "{\"repo_root\":\"/src/b\",\"tree\":\"t\"}\n{\"kind\":\"symbol\",\"repo_root\":\"/src/a\"}\n"
	if string(got) != want {
		t.Fatalf("restamped %q, want %q", got, want)
	}
	if string(stored) != string(original) {
		t.Fatal("restamp modified the stored stream")
	}
	if _, ok := restampProviderRecordsRepoRoot([]byte("{\"repo_root\":\"/src/a\"}"), "/src/a", "/src/b"); ok {
		t.Fatal("a stream without a header line was restamped")
	}
}

// missingTestTree is a well-formed tree id no test repository holds, so
// listing it fails.
var missingTestTree = strings.Repeat("ab", 20)

// HeadIndexEntries must derive exactly the keys readers and writers use, or
// fail: a tree whose languages cannot be listed is an error, never the
// every-language term a reader or writer would fall back to, which the status
// line would keep as "not indexed" under an unchanged key.
func TestHeadIndexEntriesRefusesATreeItCannotList(t *testing.T) {
	repo := identityTestRepo(t, map[string]string{"app.go": identityTestGo})
	commit, tree := ancestorTestRev(t, repo, "HEAD"), ancestorTestRev(t, repo, "HEAD^{tree}")
	cacheDir := t.TempDir()
	// Control: the listed tree yields entries.
	if head, _, _, err := HeadIndexEntries(t.Context(), repo, "identity-test", cacheDir, commit, tree, 0, 0); err != nil || len(head) == 0 {
		t.Fatalf("control: HeadIndexEntries = %v, %v", head, err)
	}
	head, _, _, err := HeadIndexEntries(t.Context(), repo, "identity-test", cacheDir, commit, missingTestTree, 0, 0)
	if err == nil {
		t.Fatalf("HeadIndexEntries keyed a tree it could not list: %v", head)
	}
	if _, memoized := keyLanguagesByTree.Load(missingTestTree); memoized {
		t.Fatal("a failed listing was memoized")
	}
}

// A reader or writer keys a tree it cannot list with every revisioned
// language. That key is the same for the writer and every later reader, it
// moves on a bump of any language, and with no language set memoized the
// store-time check has nothing to refuse.
func TestUnlistedTreeKeysEveryRevisionedLanguage(t *testing.T) {
	repo := identityTestRepo(t, map[string]string{"app.go": identityTestGo})
	options := ProviderSnapshotOptions{Profile: ProfileFull}
	key := func() string {
		t.Helper()
		key, err := searchSnapshotKey(repo, "local/fixture", "identity-test", missingTestTree, options, t.Context())
		if err != nil {
			t.Fatalf("a reader or writer could not key an unlisted tree: %v", err)
		}
		return key
	}
	written, read := key(), key()
	if written != read {
		t.Fatalf("writer key %s, reader key %s", written, read)
	}
	records := func() string {
		t.Helper()
		key, err := providerRecordsKeyForSchema(SchemaVersion, repo, "local/fixture", "identity-test", "commit", missingTestTree, "full", options, t.Context())
		if err != nil {
			t.Fatalf("provider records could not key an unlisted tree: %v", err)
		}
		return key
	}
	if records() != records() {
		t.Fatal("provider records keys of an unlisted tree differ")
	}

	// The term is the every-language one; the strict path refuses instead.
	var got, want strings.Builder
	if err := writeLanguageRevisionsKey(t.Context(), &got, repo, missingTestTree, false); err != nil {
		t.Fatal(err)
	}
	writeCacheKeyString(&want, "language-revisions", languageRevisionsDigest(allRevisionedLanguages()))
	if got.String() != want.String() {
		t.Fatal("an unlisted tree is not keyed with every revisioned language")
	}
	if err := writeLanguageRevisionsKey(t.Context(), &strings.Builder{}, repo, missingTestTree, true); err == nil {
		t.Fatal("the strict term keyed an unlisted tree")
	}

	// Any bump moves it.
	restore := identity.SetForTest(bumped("Python"))
	moved := key()
	restore()
	if moved == written {
		t.Fatal("a Python bump kept the key of an unlisted tree")
	}

	if _, memoized := keyLanguagesByTree.Load(missingTestTree); memoized {
		t.Fatal("a failed listing was memoized")
	}
	if err := refuseUncoveredLanguages(missingTestTree, slices.Sorted(maps.Keys(allRevisionedLanguages()))); err != nil {
		t.Fatalf("an entry keyed with every language was refused: %v", err)
	}
}

// HeadIndexEntries lists HEAD's tree and derives each ancestor's language set
// from its child's through one tree comparison. Each derived set, and so each
// ancestor's entries, must be what listing that ancestor gives: files added,
// removed and moved, a file no engine routes (shebang languages), a language
// that embeds others, and a submodule link, which no listing counts.
func TestAncestorLanguagesDeriveFromTheChildsListing(t *testing.T) {
	repo := identityTestRepo(t, map[string]string{"app.go": identityTestGo, "README.md": "# Notes\n"})
	write(t, repo, "app.py", identityTestPython)
	write(t, repo, "App.vue", "<template><p>{{ n }}</p></template>\n<script setup lang=\"ts\">\nconst n = 1\n</script>\n")
	ancestorTestCommit(t, repo, "python and a component")
	if err := os.Remove(filepath.Join(repo, "app.go")); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "tool", "#!/usr/bin/env python3\nprint(1)\n")
	write(t, repo, "util.ts", "export const total = (a: number) => a\n")
	ancestorTestCommit(t, repo, "drop Go, add a script and TypeScript")
	if err := os.Rename(filepath.Join(repo, "app.py"), filepath.Join(repo, "lib.rb")); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", "-A")
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+ancestorTestRev(t, repo, "HEAD")+",vendor/sub")
	git(t, repo, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "move a file, add a submodule link")

	commit, tree := ancestorTestRev(t, repo, "HEAD"), ancestorTestRev(t, repo, "HEAD^{tree}")
	cacheDir := t.TempDir()
	head, behind, walkErr, err := HeadIndexEntries(t.Context(), repo, "identity-test", cacheDir, commit, tree, 3, 0)
	if err != nil || walkErr != nil {
		t.Fatalf("HeadIndexEntries: %v, %v", err, walkErr)
	}
	if len(behind) != 3 {
		t.Fatalf("%d ancestors keyed, want 3", len(behind))
	}
	for distance := 1; distance <= 3; distance++ {
		rev := "HEAD~" + string(rune('0'+distance))
		ancestor := ancestorTestRev(t, repo, rev+"^{tree}")
		derived, ok := keyLanguagesByTree.Load(ancestor)
		if !ok {
			t.Fatalf("%s: no language set derived", rev)
		}
		keyLanguagesByTree.Delete(ancestor)
		keyLanguageCountsByTree.Delete(ancestor)
		listed, err := treeKeyLanguages(t.Context(), repo, ancestor)
		if err != nil {
			t.Fatal(err)
		}
		if got, want := slices.Sorted(maps.Keys(derived.(map[string]bool))), slices.Sorted(maps.Keys(listed)); strings.Join(got, ",") != strings.Join(want, ",") {
			t.Fatalf("%s: derived languages %v, listing gives %v", rev, got, want)
		}
		entries, _, _, err := HeadIndexEntries(t.Context(), repo, "identity-test", cacheDir, ancestorTestRev(t, repo, rev), ancestor, 0, 0)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Join(indexEntryPaths(entries), ",") != strings.Join(indexEntryPaths(behind[distance-1]), ",") {
			t.Fatalf("%s: entries %v, listing gives %v", rev, behind[distance-1], entries)
		}
	}
	if len(head) == 0 {
		t.Fatal("no entries for HEAD")
	}
}

func indexEntryPaths(entries []IndexEntry) []string {
	paths := make([]string, 0, len(entries))
	for _, entry := range entries {
		paths = append(paths, entry.Relative)
	}
	return paths
}

// TestMVerdictKeysChangeOnlyWhereTheVerdictFlips covers the language of .m
// files decided for the repository, then a folder, then the file. One
// interface file added to a folder of a MATLAB-only repository changes the key of exactly
// the .m files whose verdict flips; every other key, and every key of a file
// that is not .m, stays byte-identical to the key without any verdict.
func TestMVerdictKeysChangeOnlyWhereTheVerdictFlips(t *testing.T) {
	engine, err := rustEnginePath()
	if err != nil {
		t.Fatal(err)
	}
	function := "function y = f(x)\ny = x;\nend\n"
	before := map[string]string{
		"+pkg/f.m":   function,
		"a/g.m":      "X(red)\n",
		"b/h.m":      function,
		"lib/util.c": "int x;\n",
		"README.md":  "notes\n",
	}
	after := maps.Clone(before)
	after["a/View.xib"] = "<document/>\n"
	decide := func(files map[string]string) map[string]mVerdict {
		paths := slices.Sorted(maps.Keys(files))
		read := func(p string) (string, bool) { s, ok := files[p]; return s, ok }
		v, err := mFileVerdicts(t.Context(), engine, paths, read)
		if err != nil {
			t.Fatal(err)
		}
		return v
	}
	keys := func(files map[string]string, verdicts map[string]mVerdict) map[string]string {
		c := &indexExtraction{entry: cacheEntry{relative: "ns"}, mVerdicts: verdicts}
		out := map[string]string{}
		for p, source := range files {
			language := "Objective-C"
			if !isMPath(p) {
				language = "other"
			}
			if v, ok := verdicts[p]; ok {
				language = v.Language
			}
			out[p] = c.inputKey(providerFileResult{path: p, language: language, source: source}, "rev")
		}
		return out
	}
	vBefore, vAfter := decide(before), decide(after)
	// Function files keep MATLAB by their own strong evidence; the call-only
	// file follows its scope.
	if !maps.Equal(vBefore, map[string]mVerdict{"+pkg/f.m": {"MATLAB", "file"}, "a/g.m": {"MATLAB", "repo"}, "b/h.m": {"MATLAB", "file"}}) {
		t.Fatalf("before: %+v", vBefore)
	}
	want := map[string]mVerdict{
		"+pkg/f.m": {"MATLAB", "file"},
		"a/g.m":    {"Objective-C", "folder"},
		"b/h.m":    {"MATLAB", "file"},
	}
	if !maps.Equal(vAfter, want) {
		t.Fatalf("after: %+v", vAfter)
	}
	kBefore, kAfter := keys(before, vBefore), keys(after, vAfter)
	plain := keys(before, nil)
	for p := range before {
		flipped := vBefore[p] != vAfter[p]
		if changed := kBefore[p] != kAfter[p]; changed != flipped {
			t.Errorf("%s: key changed %v, verdict flipped %v", p, changed, flipped)
		}
		if !isMPath(p) && kBefore[p] != plain[p] {
			t.Errorf("%s: a file that is not .m has another key", p)
		}
	}
	// A companion that cannot answer is an error the provider reports.
	if _, err := mFileVerdicts(t.Context(), filepath.Join(t.TempDir(), "missing"), slices.Sorted(maps.Keys(before)), func(string) (string, bool) { return "", false }); err == nil {
		t.Fatal("a missing companion gave verdicts")
	}
}

// TestOverlayReusesAMFileOnlyUnderTheSameVerdict: an unchanged .m file is
// read in the same language under the same verdict, whatever the guard made
// of it, and is read again when its verdict changed or is unknown.
func TestOverlayReusesAMFileOnlyUnderTheSameVerdict(t *testing.T) {
	cached := map[string]FileRecord{
		"a/f.m":  {Path: "a/f.m", Blob: "b1", ID: "f", Language: "Objective-C"},
		"a/g.go": {Path: "a/g.go", Blob: "b2", ID: "g", Language: "Go"},
	}
	matlab := mVerdict{"MATLAB", "repo"}
	for _, c := range []struct {
		name      string
		now, head map[string]mVerdict
		path      string
		reuse     bool
	}{
		// Read as Objective-C by the guard under a MATLAB verdict: reused.
		{"guarded file, same verdict", map[string]mVerdict{"a/f.m": matlab}, map[string]mVerdict{"a/f.m": matlab}, "a/f.m", true},
		// The folder turned mixed: the file decides now.
		{"folder turns mixed", map[string]mVerdict{"a/f.m": {"Objective-C", "file"}}, map[string]mVerdict{"a/f.m": {"MATLAB", "folder"}}, "a/f.m", false},
		{"head verdicts unknown", map[string]mVerdict{"a/f.m": matlab}, nil, "a/f.m", false},
		{"a file that is not .m", nil, nil, "a/g.go", true},
	} {
		o := &bodyOverlay{files: cached, mVerdicts: c.now, headMVerdicts: c.head}
		r := providerFileResult{path: c.path}
		file := FileRecord{Path: c.path, Blob: cached[c.path].Blob, ID: cached[c.path].ID}
		if got := o.reuse(&r, file, ""); got != c.reuse {
			t.Errorf("%s: reuse %v, want %v", c.name, got, c.reuse)
		}
	}
}

// TestSelectiveAndFullSnapshotsReadAMFileAlike: the verdict comes from the
// whole listing, so a snapshot restricted to one file reads it as the full
// one does.
func TestSelectiveAndFullSnapshotsReadAMFileAlike(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := identityTestRepo(t, map[string]string{"data.mat": "x", "calls.m": "X(red)\n", "f.m": "function y = f(x)\ny = x;\nend\n"})
	language := func(only []string) string {
		got := ""
		err := streamSnapshotWithWorkerCount(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true, OnlyFiles: only}, 1, func(record any) error {
			if f, ok := record.(FileRecord); ok && f.Path == "calls.m" {
				got = f.Language
			}
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
		return got
	}
	full, selective := language(nil), language([]string{"calls.m"})
	if full != "MATLAB" || selective != full {
		t.Fatalf("full %q, selective %q", full, selective)
	}
}

// TestMVerdictBatchesBoundTheExchange: contents spread over several batches
// give the verdicts one batch gives, and a cancelled exchange ends with an
// error the provider reports as its one fallback warning.
func TestMVerdictBatchesBoundTheExchange(t *testing.T) {
	engine, err := rustEnginePath()
	if err != nil {
		t.Fatal(err)
	}
	files := map[string]string{"A.h": "", "ok.m": "X(red)\n"}
	for k := range 12 {
		files["f"+strings.Repeat("x", k)+".m"] = "function y = f(x)\ny = x;\nend\n"
	}
	files["stray.m"] = "#import <Foundation/Foundation.h>\n@implementation A\n@end\n"
	paths := slices.Sorted(maps.Keys(files))
	read := func(p string) (string, bool) { s, ok := files[p]; return s, ok }
	decide := func(bound int) map[string]mVerdict {
		saved := mVerdictBatchBytes
		mVerdictBatchBytes = bound
		defer func() { mVerdictBatchBytes = saved }()
		v, err := mFileVerdicts(t.Context(), engine, paths, read)
		if err != nil {
			t.Fatal(err)
		}
		return v
	}
	if one, many := decide(1<<30), decide(40); !maps.Equal(one, many) {
		t.Fatalf("one batch %+v, many %+v", one, many)
	}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	cancelling := func(p string) (string, bool) { cancel(); return files[p], true }
	_, err = mFileVerdicts(ctx, engine, paths, cancelling)
	if err == nil {
		t.Fatal("a cancelled exchange gave verdicts")
	}
	if w := mLanguageFallbackWarning(err); w.Code != mLanguageFallbackCode {
		t.Fatalf("warning %+v", w)
	}
}

// TestAReusedFileKeepsItsLanguage: a file the overlay reused is sent in the
// language it was read as, the guard's Objective-C under a MATLAB verdict
// included; a file read afresh is sent in its verdict's language.
func TestAReusedFileKeepsItsLanguage(t *testing.T) {
	verdicts := map[string]mVerdict{"Bridge.m": {"MATLAB", "repo"}}
	if l, decided := mSourceLanguage(providerFileResult{path: "Bridge.m", language: "Objective-C", reused: true}, verdicts); l != "Objective-C" || decided {
		t.Fatalf("reused: %q %v", l, decided)
	}
	if l, decided := mSourceLanguage(providerFileResult{path: "Bridge.m", language: "Objective-C"}, verdicts); l != "MATLAB" || !decided {
		t.Fatalf("fresh: %q %v", l, decided)
	}
}

// TestAStrayFileChangesNoOtherKey: in a MATLAB repository one file whose
// content names Objective-C keeps its own language and leaves every other
// .m file's verdict and key as they were.
func TestAStrayFileChangesNoOtherKey(t *testing.T) {
	engine, err := rustEnginePath()
	if err != nil {
		t.Fatal(err)
	}
	files := map[string]string{"script.m": "X(red)\n"}
	for k := range 20 {
		files["f"+strings.Repeat("x", k)+".m"] = "function y = f(x)\ny = x;\nend\n"
	}
	keys := func(files map[string]string) map[string]string {
		paths := slices.Sorted(maps.Keys(files))
		v, err := mFileVerdicts(t.Context(), engine, paths, func(p string) (string, bool) { s, ok := files[p]; return s, ok })
		if err != nil {
			t.Fatal(err)
		}
		c := &indexExtraction{entry: cacheEntry{relative: "ns"}, mVerdicts: v}
		out := map[string]string{}
		for p, source := range files {
			language, _ := mSourceLanguage(providerFileResult{path: p, language: "Objective-C"}, v)
			out[p] = c.inputKey(providerFileResult{path: p, language: language, source: source}, "rev")
		}
		return out
	}
	without := keys(files)
	with := maps.Clone(files)
	with["stray.m"] = "#import <Foundation/Foundation.h>\n@implementation A\n@end\n"
	withKeys := keys(with)
	delete(withKeys, "stray.m")
	if !maps.Equal(without, withKeys) {
		t.Fatal("the stray file changed another file's key")
	}
}

// TestMFallbackVerdictsReadEveryMFileAsObjectiveC: when the companion cannot
// decide, every .m file, and nothing else, is Objective-C.
func TestMFallbackVerdictsReadEveryMFileAsObjectiveC(t *testing.T) {
	got := mFallbackVerdicts([]string{"a/f.m", "B.M", "c.h", "d.mm", "e.go"})
	want := map[string]mVerdict{"a/f.m": {"Objective-C", "fallback"}, "B.M": {"Objective-C", "fallback"}}
	if !maps.Equal(got, want) {
		t.Fatalf("fallback %+v", got)
	}
	if w := mLanguageFallbackWarning(errors.New("x")); !strings.Contains(w.EffectOnCompleteness, "every .m file is read as Objective-C") {
		t.Fatalf("warning %q", w.EffectOnCompleteness)
	}
}
