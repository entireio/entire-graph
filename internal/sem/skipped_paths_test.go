package sem

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestInTreeLinkTarget(t *testing.T) {
	for _, tc := range []struct{ link, target, want string }{
		{"pkg/link.ts", "../src/real.ts", "src/real.ts"},
		{"link.go", "real.go", "real.go"},
		{"a/b/link", "./c", "a/b/c"},
		{"link.ts", "../outside.ts", ""},
		{"pkg/link.ts", "../../outside.ts", ""},
		{"link.ts", "/etc/passwd", ""},
		{"link.ts", ".git/config", ""},
		{"link.ts", "", ""},
		{"pkg/link", "..", ""},
		// The target is used byte for byte.
		{"link.ts", " real.ts", " real.ts"},
	} {
		if got := inTreeLinkTarget(tc.link, tc.target); got != tc.want {
			t.Errorf("inTreeLinkTarget(%q, %q) = %q, want %q", tc.link, tc.target, got, tc.want)
		}
	}
}

func TestMentionWord(t *testing.T) {
	for in, want := range map[string]string{"Vend": "Vend", "pkg.Type.Method": "Method", "a::b": "b", "Foo()": "Foo", "": "", "...": ""} {
		if got := mentionWord(in); got != want {
			t.Errorf("mentionWord(%q) = %q, want %q", in, got, want)
		}
	}
}

func TestRetargetedSymlinkDeclinesWorktreeReuse(t *testing.T) {
	// A C include through a link: the JS import probe would refuse any link
	// on its own, so this exercises the symlink check itself.
	repo := cacheTestRepo(t)
	write(t, repo, "include/real.h", "int real(void);\n")
	write(t, repo, "include/other.h", "int other(void);\n")
	write(t, repo, "main.c", "#include \"link.h\"\nint main(void) { return real(); }\n")
	if err := os.Symlink("include/real.h", filepath.Join(repo, "link.h")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	requireGitSymlinks(t, repo)
	ancestorTestCommit(t, repo, "linked sources")
	opts := ProviderSnapshotOptions{Profile: ProfileFull, Worktree: true}
	if compareWorktree(t.Context(), repo, opts) == nil {
		_, tree, err := resolveCommittedHEAD(t.Context(), repo)
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := verifiedWorktreeLinks(t.Context(), repo, tree); !ok {
			t.Fatal("the link check rejected an unchanged symlink")
		}
		// The precondition, not the check under test: something else in the
		// proof declines this fixture here (seen on the Windows runner).
		t.Skip("committed-snapshot reuse is unavailable for this fixture on this platform")
	}
	if err := os.Remove(filepath.Join(repo, "link.h")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("include/other.h", filepath.Join(repo, "link.h")); err != nil {
		t.Fatal(err)
	}
	if compareWorktree(t.Context(), repo, opts) != nil {
		t.Fatal("a retargeted symlink still allowed committed-snapshot reuse")
	}
}

func TestBuiltinDirOverrideNamesTheVendoredDirectory(t *testing.T) {
	dir := t.TempDir()
	matcher := func(name, content string) ignoreMatcher {
		path := filepath.Join(dir, name)
		if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
		var ignore, include []string
		if name == "include" {
			include = []string{path}
		} else {
			ignore = []string{path}
		}
		m, err := loadExplicitIgnoreMatcher(dir, ignore, include)
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	for _, tc := range []struct {
		file, rules, rel string
		want             bool
	}{
		{"include", "vendor/\n", "vendor/x/v.go", true},
		{"include", "src/vendor/\n", "src/vendor/x.go", true},
		{"include", "vendor/pkg/\n", "vendor/pkg/v.go", true},
		{"ignore", "!vendor/\n", "a/vendor/v.go", true},
		// A parent of the vendored directory, a file glob and a wildcard-led
		// negation name no vendored directory.
		{"include", "src/\n", "src/vendor/x.go", false},
		{"ignore", "!src/\n", "src/vendor/x.go", false},
		{"include", "*.go\n", "vendor/x/v.go", false},
		{"ignore", "!*/\n", "vendor/x/v.go", false},
	} {
		if got := matcher(tc.file, tc.rules).ReincludesPath(tc.rel); got != tc.want {
			t.Errorf("%s %q: ReincludesPath(%q) = %v, want %v", tc.file, tc.rules, tc.rel, got, tc.want)
		}
	}
	for _, tc := range []struct {
		rules, rel string
		want       bool
	}{
		{"vendor/\n", "vendor", true},
		{"src/vendor/\n", "src/vendor", true},
		{"src/\n", "src/vendor", false},
		{"*.go\n", "vendor", false},
	} {
		if got := matcher("include", tc.rules).ReincludesDescendant(tc.rel); got != tc.want {
			t.Errorf("include %q: ReincludesDescendant(%q) = %v, want %v", tc.rules, tc.rel, got, tc.want)
		}
	}
}

func TestNewSkipReportCapsListButCountsAll(t *testing.T) {
	var skipped []SkippedPath
	for i := 0; i < maxReportedSkippedPaths+5; i++ {
		skipped = append(skipped, SkippedPath{Path: fmt.Sprintf("vendor/%04d.go", i), Reason: SkipBuiltinDirectoryRule})
	}
	skipped = append(skipped, SkippedPath{Path: "vendor/0000.go", Reason: SkipSize})
	report := newSkipReport(skipped, maxReportedSkippedPaths)
	if report.Total != maxReportedSkippedPaths+5 || report.ByReason[SkipBuiltinDirectoryRule] != report.Total ||
		len(report.Paths) != maxReportedSkippedPaths || !report.PathsTruncated || report.Paths[0].Path != "vendor/0000.go" {
		t.Fatalf("capped report = total %d, by reason %v, %d paths, truncated %v", report.Total, report.ByReason, len(report.Paths), report.PathsTruncated)
	}
	if full := newSkipReport(skipped, 0); len(full.Paths) != full.Total || full.PathsTruncated {
		t.Fatalf("uncapped report lists %d of %d", len(full.Paths), full.Total)
	}
}

func TestCommittedSkipReportRefusesAnotherRevision(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "main.go", "package main\n")
	ancestorTestCommit(t, repo, "fixture")
	if _, err := CommittedSkipReport(t.Context(), repo, "0000000000000000000000000000000000000000", ProviderSnapshotOptions{}, nil); err == nil || !strings.Contains(err.Error(), "HEAD moved") {
		t.Fatalf("report for another revision: err = %v", err)
	}
	commit, _, err := resolveCommittedHEAD(t.Context(), repo)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := CommittedSkipReport(t.Context(), repo, commit, ProviderSnapshotOptions{}, nil); err != nil {
		t.Fatal(err)
	}
}

func TestPlainFileLinkCheckoutMatches(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "real.h", "int real(void);\n")
	if err := os.Symlink("real.h", filepath.Join(repo, "link.h")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	requireGitSymlinks(t, repo)
	ancestorTestCommit(t, repo, "linked")
	_, tree, err := resolveCommittedHEAD(t.Context(), repo)
	if err != nil {
		t.Fatal(err)
	}
	// What core.symlinks=false checks out: a plain file holding the target.
	if out, err := exec.Command("git", "-C", repo, "config", "core.symlinks", "false").CombinedOutput(); err != nil {
		t.Fatalf("git config: %v: %s", err, out)
	}
	if err := os.Remove(filepath.Join(repo, "link.h")); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "link.h", "real.h")
	if _, ok := verifiedWorktreeLinks(t.Context(), repo, tree); !ok {
		t.Fatal("a plain-file link checkout did not match its committed link")
	}
	write(t, repo, "link.h", "other.h")
	if _, ok := verifiedWorktreeLinks(t.Context(), repo, tree); ok {
		t.Fatal("a changed plain-file link still matched")
	}
}

func TestFlaggedLinkDeclinesWorktreeReuse(t *testing.T) {
	repo := cacheTestRepo(t)
	write(t, repo, "include/real.h", "int real(void);\n")
	write(t, repo, "include/other.h", "int other(void);\n")
	if err := os.Symlink("include/real.h", filepath.Join(repo, "link.h")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	requireGitSymlinks(t, repo)
	ancestorTestCommit(t, repo, "linked")
	_, tree, err := resolveCommittedHEAD(t.Context(), repo)
	if err != nil {
		t.Fatal(err)
	}
	for _, flag := range []string{"--assume-unchanged", "--skip-worktree"} {
		if out, err := exec.Command("git", "-C", repo, "update-index", flag, "link.h").CombinedOutput(); err != nil {
			t.Fatalf("update-index %s: %v: %s", flag, err, out)
		}
		if err := os.Remove(filepath.Join(repo, "link.h")); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink("include/other.h", filepath.Join(repo, "link.h")); err != nil {
			t.Fatal(err)
		}
		// Git now reports the retargeted link unchanged; the check must not.
		if _, ok := verifiedWorktreeLinks(t.Context(), repo, tree); ok {
			t.Fatalf("a link flagged %s and retargeted still matched", flag)
		}
		if out, err := exec.Command("git", "-C", repo, "update-index", "--no"+flag[1:], "link.h").CombinedOutput(); err != nil {
			t.Fatalf("clear %s: %v: %s", flag, err, out)
		}
	}
}

// requireGitSymlinks skips unless Git in repo stores symlinks as links; with
// core.symlinks=false (the Windows default) it commits them as plain files.
func requireGitSymlinks(t *testing.T, repo string) {
	t.Helper()
	out, err := exec.Command("git", "-C", repo, "config", "--bool", "--default", "true", "core.symlinks").Output()
	if err != nil || strings.TrimSpace(string(out)) != "true" {
		t.Skip("core.symlinks is false")
	}
}

func TestCheckoutChildListingWarnings(t *testing.T) {
	// The child normally has no file cap. Exercise the listing merge
	// directly so a file diagnostic and a snapshot warning both survive.
	parent := ProviderWarning{Code: "W_FILE_LIMIT", Detail: "parent"}
	file := ProviderWarning{Code: "W_REPO_IGNORED_SOURCE", FilePath: "src/lib.ts", Severity: "warning"}
	limit := ProviderWarning{Code: "W_FILE_LIMIT", Detail: "child"}
	combined := openedSource{warnings: []ProviderWarning{parent}}
	child := openedSource{warnings: []ProviderWarning{file, limit}}
	if !combined.addCheckoutListing("parts/one", child, combined.ignores) {
		t.Fatal("visible checkout lost its provenance")
	}
	if child.warnings[0] != file {
		t.Fatal("merge changed the original child diagnostic")
	}
	file.FilePath = "parts/one/src/lib.ts"
	if len(combined.warnings) != 3 || combined.warnings[0] != parent || combined.warnings[1] != file || combined.warnings[2] != limit {
		t.Fatalf("merged warnings: %+v", combined.warnings)
	}
}

func TestCheckoutListingKeepsAncestorPolicy(t *testing.T) {
	root := t.TempDir()
	writeFile(t, root, "parts/.graphignore", "one/hidden.ts\none/dependency/\n")
	writeFile(t, root, "parts/.gitignore", "one/ignored.ts\n")
	writeFile(t, root, "other/.graphignore", "one/visible.ts\n")
	stack := newNestedIgnoreStack(root, ignoreMatcher{})
	defer stack.close()
	if err := stack.enter("parts"); err != nil {
		t.Fatal(err)
	}
	policy := stack.checkoutPolicy("parts/one")
	remaining := stack.budget.remaining
	// The listing is joined after the walk has moved on to other scopes.
	if err := stack.enter("other"); err != nil {
		t.Fatal(err)
	}
	if err := stack.enter(""); err != nil {
		t.Fatal(err)
	}
	if stack.budget.remaining != remaining {
		t.Fatal("departed scope released rules still used by a selected checkout")
	}

	child := openedSource{
		paths:      []string{"visible.ts", "hidden.ts", "ignored.ts"},
		emptyFiles: map[string]bool{"visible.ts": true, "hidden.ts": true},
		warnings:   []ProviderWarning{{FilePath: "visible.ts"}, {FilePath: "hidden.ts"}},
		skipped:    []SkippedPath{{Path: "dependency", Reason: SkipSubmodule}, {Path: "link.ts", Reason: SkipSymlink}},
		aliases:    map[string]string{"link.ts": "visible.ts", "hidden.ts": "visible.ts", "other.ts": "hidden.ts"},
	}
	combined := openedSource{emptyFiles: map[string]bool{}}
	if !combined.addCheckoutListing("parts/one", child, policy) {
		t.Fatal("visible file lost its checkout")
	}
	const visible = "parts/one/visible.ts"
	const link = "parts/one/link.ts"
	if len(combined.paths) != 1 || combined.paths[0] != visible || len(combined.emptyFiles) != 1 || !combined.emptyFiles[visible] {
		t.Fatalf("paths %v, empty files %v", combined.paths, combined.emptyFiles)
	}
	if len(combined.warnings) != 1 || combined.warnings[0].FilePath != visible ||
		len(combined.skipped) != 1 || combined.skipped[0].Path != link ||
		len(combined.aliases) != 1 || combined.aliases[link] != visible {
		t.Fatalf("warnings %v, skipped %v, aliases %v", combined.warnings, combined.skipped, combined.aliases)
	}
}

func TestStagedGitlinkDeclinesWorktreeReuse(t *testing.T) {
	repo := cacheTestRepo(t)
	commit, _, err := resolveCommittedHEAD(t.Context(), repo)
	if err != nil {
		t.Fatal(err)
	}
	// No regular file changes. Reusing HEAD would lose the staged skip.
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+commit+",dep")
	if compareWorktree(t.Context(), repo, ProviderSnapshotOptions{Profile: ProfileFull, Worktree: true}) != nil {
		t.Fatal("reused a committed snapshot without the staged gitlink")
	}
}
