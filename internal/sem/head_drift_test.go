package sem

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
)

func TestHeadDriftPathsNamesOnlyEditedFiles(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	git(t, repo, "config", "core.autocrlf", "false")
	files := map[string]string{
		"edited.go":       "package p\n\nfunc A() int { return 1 }\n",
		"same_size.go":    "package p\n\nfunc B() int { return 1 }\n",
		"unchanged.go":    "package p\n\nfunc C() int { return 1 }\n",
		"crlf_only.go":    "package p\n\nfunc D() int { return 1 }\n",
		"deleted.go":      "package p\n\nfunc E() int { return 1 }\n",
		"sub/nested.go":   "package sub\n\nfunc F() int { return 1 }\n",
		"replaced_dir.go": "package p\n",
	}
	for path, content := range files {
		write(t, repo, path, content)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	tree := strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD^{tree}"))

	write(t, repo, "edited.go", "package p\n\nfunc A() int { return 1 + 41 }\n")
	write(t, repo, "same_size.go", "package p\n\nfunc B() int { return 7 }\n")
	write(t, repo, "crlf_only.go", "package p\r\n\r\nfunc D() int { return 1 }\r\n")
	write(t, repo, "sub/nested.go", "package sub\n\nfunc F() int { return 2 }\n")
	write(t, repo, "untracked.go", "package p\n")
	if err := os.Remove(filepath.Join(repo, "deleted.go")); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(repo, "replaced_dir.go")); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(filepath.Join(repo, "replaced_dir.go"), 0o755); err != nil {
		t.Fatal(err)
	}

	asked := []string{"edited.go", "same_size.go", "unchanged.go", "crlf_only.go", "deleted.go",
		"sub/nested.go", "replaced_dir.go", "untracked.go", "edited.go", ""}
	got := HeadDriftPaths(t.Context(), repo, tree, asked)
	want := []string{"deleted.go", "edited.go", "replaced_dir.go", "same_size.go", "sub/nested.go"}
	if !slices.Equal(got.Changed, want) || got.Unchecked != 0 {
		t.Fatalf("HeadDriftPaths = %+v, want %q and nothing unchecked", got, want)
	}

	// An answer for --repo sub names paths relative to sub.
	if got := HeadDriftPaths(t.Context(), filepath.Join(repo, "sub"), tree, []string{"nested.go"}); !slices.Equal(got.Changed, []string{"nested.go"}) {
		t.Fatalf("HeadDriftPaths under sub = %+v, want [nested.go]", got)
	}
	// A working-tree answer has no tree to drift from.
	if got := HeadDriftPaths(t.Context(), repo, "", asked); got.Changed != nil || got.Unchecked != 0 {
		t.Fatalf("HeadDriftPaths without a tree = %+v, want nil", got)
	}
}

func TestHeadDriftPathsTreatsASymlinkReplacementAsChanged(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("symlink creation needs privileges on Windows")
	}
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "target.go", "package p\n")
	write(t, repo, "linked.go", "package p\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	tree := strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD^{tree}"))
	if err := os.Remove(filepath.Join(repo, "linked.go")); err != nil {
		t.Fatal(err)
	}
	// Same bytes behind the link: the file is still not what HEAD holds.
	if err := os.Symlink("target.go", filepath.Join(repo, "linked.go")); err != nil {
		t.Fatal(err)
	}
	if got := HeadDriftPaths(t.Context(), repo, tree, []string{"linked.go", "target.go"}); !slices.Equal(got.Changed, []string{"linked.go"}) {
		t.Fatalf("HeadDriftPaths = %+v, want [linked.go]", got)
	}
}

// A check cut short by its file or byte bound says how many files it skipped,
// so a partial check is never read as a clean one.
func TestHeadDriftPathsCountsFilesPastItsBounds(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	for _, name := range []string{"a.go", "b.go", "c.go"} {
		write(t, repo, name, "package p\n")
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	tree := strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD^{tree}"))
	for _, name := range []string{"a.go", "b.go", "c.go"} {
		write(t, repo, name, "package q\n")
	}
	paths := []string{"c.go", "b.go", "a.go"}

	// Two files fit the path bound; the third, in sorted order, is counted.
	got := headDriftPaths(t.Context(), repo, tree, paths, 2, maxHeadDriftBytes)
	if !slices.Equal(got.Changed, []string{"a.go", "b.go"}) || got.Unchecked != 1 {
		t.Fatalf("path bound: %+v, want [a.go b.go] and 1 unchecked", got)
	}
	// Each file is 10 bytes; a 15-byte budget reads one.
	got = headDriftPaths(t.Context(), repo, tree, paths, maxHeadDriftPaths, 15)
	if !slices.Equal(got.Changed, []string{"a.go"}) || got.Unchecked != 2 {
		t.Fatalf("byte bound: %+v, want [a.go] and 2 unchecked", got)
	}
}

func TestHeadDriftPathsInASHA256Repository(t *testing.T) {
	repo := t.TempDir()
	cmd := exec.Command("git", "init", "--object-format=sha256", repo)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Skipf("Git lacks sha256: %v %s", err, out)
	}
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "edited.go", "package p\n")
	write(t, repo, "same.go", "package p\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	tree := strings.TrimSpace(gitOutput(t, repo, "rev-parse", "HEAD^{tree}"))
	if len(tree) != 64 {
		t.Fatalf("tree %q is not a SHA-256 ID", tree)
	}
	write(t, repo, "edited.go", "package q\n")
	got := HeadDriftPaths(t.Context(), repo, tree, []string{"edited.go", "same.go"})
	if !slices.Equal(got.Changed, []string{"edited.go"}) || got.Unchecked != 0 {
		t.Fatalf("HeadDriftPaths = %+v, want [edited.go]", got)
	}
}

func TestHeadDriftPathsSharesLimitsAcrossCheckouts(t *testing.T) {
	t.Setenv("GIT_ALLOW_PROTOCOL", "")
	root := t.TempDir()
	child := filepath.Join(root, "child")
	for _, repo := range []string{root, child} {
		git(t, root, "init", "-q", repo)
		write(t, repo, "a.go", "package p\n")
		git(t, repo, "add", "a.go")
		git(t, repo, "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "base")
		write(t, repo, "a.go", "package q\n")
	}
	ctx, err := WithCheckouts(t.Context(), root, false, []string{"child"})
	if err != nil {
		t.Fatal(err)
	}
	tree := strings.TrimSpace(gitOutput(t, root, "rev-parse", "HEAD^{tree}"))
	paths := []string{"child/a.go", "a.go", "child/a.go"}
	got := HeadDriftPaths(ctx, root, tree, paths)
	if !slices.Equal(got.Changed, []string{"a.go", "child/a.go"}) || got.Unchecked != 0 {
		t.Fatalf("combined answer: %+v", got)
	}
	for _, got := range []HeadDrift{
		headDriftPaths(ctx, root, tree, paths, 1, maxHeadDriftBytes),
		headDriftPaths(ctx, root, tree, paths, maxHeadDriftPaths, 15),
	} {
		if !slices.Equal(got.Changed, []string{"a.go"}) || got.Unchecked != 1 {
			t.Fatalf("combined limit: %+v", got)
		}
	}
	if err := os.Rename(filepath.Join(child, ".git"), filepath.Join(child, "moved")); err != nil {
		t.Fatal(err)
	}
	got = HeadDriftPaths(ctx, root, tree, paths)
	if !slices.Equal(got.Changed, []string{"a.go"}) || got.Unchecked != 1 {
		t.Fatalf("missing child metadata: %+v", got)
	}
}
