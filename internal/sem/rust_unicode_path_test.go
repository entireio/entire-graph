package sem

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// A file named decomposed on disk, as macOS input methods and older macOS
// checkouts produce, is imported by a composed name. Git on a normalising
// file system (APFS, HFS+) lists it composed; elsewhere it keeps the
// decomposed bytes. Either way the snapshot lists the path Git lists and the
// import resolves, in the working tree and in the committed tree, with Git's
// path quoting (core.quotepath) switched on.
func TestRustImportsResolveAcrossPathNormalForms(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	git(t, repo, "config", "core.quotepath", "true")
	decomposed := "cafe\u0301_mod.py"
	files := map[string]string{
		decomposed:          "def helper():\n    return 1\n",
		"main.py":           "from caf\u00e9_mod import helper\n\n\ndef run():\n    return helper()\n",
		"\u5408\u8ba1/a.py": "def total():\n    return 2\n",
		"use.py":            "from \u5408\u8ba1.a import total\n\n\ndef run():\n    return total()\n",
	}
	for path, source := range files {
		full := filepath.Join(repo, filepath.FromSlash(path))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(source), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "paths in either normal form")
	listed := strings.Split(strings.TrimSuffix(gitInput(t, repo, "", "ls-files", "-z"), "\x00"), "\x00")
	for _, worktree := range []bool{false, true} {
		snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: worktree, Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		var paths []string
		for _, file := range snapshot.Files {
			paths = append(paths, file.Path)
		}
		if strings.Join(paths, "|") != strings.Join(listed, "|") {
			t.Fatalf("worktree=%v: snapshot paths %q, git lists %q", worktree, paths, listed)
		}
		imports := map[string]bool{}
		for _, relation := range snapshot.Relations {
			if relation.Type == "IMPORTS" {
				imports[relation.FromID+" -> "+relation.ToID] = true
			}
		}
		for _, want := range []struct{ from, to string }{{"main.py", "_mod.py"}, {"use.py", "/a.py"}} {
			found := false
			for edge := range imports {
				from, to, _ := strings.Cut(edge, " -> ")
				if strings.HasSuffix(from, ":file:"+want.from) && strings.Contains(to, ":file:") && strings.HasSuffix(to, want.to) {
					found = true
				}
			}
			if !found {
				t.Errorf("worktree=%v: no import from %s to *%s in %v", worktree, want.from, want.to, imports)
			}
		}
	}
}
