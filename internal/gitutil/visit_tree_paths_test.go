package gitutil

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"testing"
)

// VisitTreePaths lists every blob of a tree from its root, also when run in a
// subdirectory, and skips submodule links.
func TestVisitTreePathsListsBlobsFromTheRoot(t *testing.T) {
	repo := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = repo
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	run("init", "--quiet")
	run("config", "user.name", "Entire Graph Test")
	run("config", "user.email", "graph@example.com")
	for name, content := range map[string]string{"a.go": "package a\n", "pkg/b.py": "x = 1\n", "pkg/deep/c d.rb": "x\n"} {
		full := filepath.Join(repo, name)
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	run("add", "-A")
	run("-c", "commit.gpgsign=false", "commit", "-q", "-m", "initial")
	commit := run("rev-parse", "HEAD")
	// A submodule link is a commit entry in the tree, not a blob.
	run("update-index", "--add", "--cacheinfo", "160000,"+commit+",vendor/mod")
	tree := run("write-tree")
	var got []string
	if err := VisitTreePaths(context.Background(), filepath.Join(repo, "pkg"), tree, func(path string) { got = append(got, path) }); err != nil {
		t.Fatal(err)
	}
	sort.Strings(got)
	if want := []string{"a.go", "pkg/b.py", "pkg/deep/c d.rb"}; !reflect.DeepEqual(got, want) {
		t.Fatalf("VisitTreePaths = %q, want %q", got, want)
	}
}
