package sem

import (
	"os"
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
	if !slices.Equal(got, want) {
		t.Fatalf("HeadDriftPaths = %q, want %q", got, want)
	}

	// An answer for --repo sub names paths relative to sub.
	if got := HeadDriftPaths(t.Context(), filepath.Join(repo, "sub"), tree, []string{"nested.go"}); !slices.Equal(got, []string{"nested.go"}) {
		t.Fatalf("HeadDriftPaths under sub = %q, want [nested.go]", got)
	}
	// A working-tree answer has no tree to drift from.
	if got := HeadDriftPaths(t.Context(), repo, "", asked); got != nil {
		t.Fatalf("HeadDriftPaths without a tree = %q, want nil", got)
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
	if got := HeadDriftPaths(t.Context(), repo, tree, []string{"linked.go", "target.go"}); !slices.Equal(got, []string{"linked.go"}) {
		t.Fatalf("HeadDriftPaths = %q, want [linked.go]", got)
	}
}
