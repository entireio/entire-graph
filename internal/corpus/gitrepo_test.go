package corpus_test

import (
	"bytes"
	"compress/zlib"
	"crypto/sha1"
	"encoding/hex"
	"fmt"
	"os"
	"path"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// needsGit reports whether committing these files needs Git itself: an
// ignore or attributes file changes what `git add -A` stores, and only Git
// applies those rules faithfully.
func needsGit(files []corpus.File) bool {
	for _, file := range files {
		switch path.Base(file.Path) {
		case ".gitignore", ".gitattributes":
			return true
		}
	}
	return false
}

// writeRepo creates dir/.git holding one commit of exactly these files, as
// `git init && git add -A && git commit` would for a tree with no ignore or
// attributes files. Starting three Git processes per fixture is most of the
// corpus's run time on macOS and Windows, where a process start is slow.
func writeRepo(dir string, files []corpus.File) error {
	gitDir := filepath.Join(dir, ".git")
	for _, sub := range []string{"objects", "refs/heads", "refs/tags"} {
		if err := os.MkdirAll(filepath.Join(gitDir, filepath.FromSlash(sub)), 0o755); err != nil {
			return err
		}
	}
	root := &treeNode{children: map[string]*treeNode{}}
	for _, file := range files {
		id, err := writeObject(gitDir, "blob", file.Data)
		if err != nil {
			return err
		}
		node := root
		parts := strings.Split(file.Path, "/")
		for _, part := range parts[:len(parts)-1] {
			child := node.children[part]
			if child == nil {
				child = &treeNode{children: map[string]*treeNode{}}
				node.children[part] = child
			}
			node = child
		}
		node.children[parts[len(parts)-1]] = &treeNode{blob: id}
	}
	tree, err := root.write(gitDir)
	if err != nil {
		return err
	}
	const who = "fixture <fixture@example.invalid> 946684800 +0000"
	commit := fmt.Sprintf("tree %s\nauthor %s\ncommitter %s\n\nfixture\n", tree, who, who)
	id, err := writeObject(gitDir, "commit", []byte(commit))
	if err != nil {
		return err
	}
	for name, content := range map[string]string{
		"HEAD":            "ref: refs/heads/main\n",
		"refs/heads/main": id + "\n",
		"config":          "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
	} {
		if err := os.WriteFile(filepath.Join(gitDir, filepath.FromSlash(name)), []byte(content), 0o644); err != nil {
			return err
		}
	}
	return nil
}

type treeNode struct {
	blob     string
	children map[string]*treeNode
}

func (n *treeNode) write(gitDir string) (string, error) {
	type entry struct {
		name, sortKey, mode, id string
	}
	entries := make([]entry, 0, len(n.children))
	for name, child := range n.children {
		if child.children == nil {
			entries = append(entries, entry{name, name, "100644", child.blob})
			continue
		}
		id, err := child.write(gitDir)
		if err != nil {
			return "", err
		}
		// Git orders a subtree as if its name ended in a slash.
		entries = append(entries, entry{name, name + "/", "40000", id})
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].sortKey < entries[j].sortKey })
	var body bytes.Buffer
	for _, e := range entries {
		raw, err := hex.DecodeString(e.id)
		if err != nil {
			return "", err
		}
		fmt.Fprintf(&body, "%s %s\x00", e.mode, e.name)
		body.Write(raw)
	}
	return writeObject(gitDir, "tree", body.Bytes())
}

func writeObject(gitDir, kind string, data []byte) (string, error) {
	object := append([]byte(fmt.Sprintf("%s %d\x00", kind, len(data))), data...)
	sum := sha1.Sum(object)
	id := hex.EncodeToString(sum[:])
	target := filepath.Join(gitDir, "objects", id[:2], id[2:])
	if _, err := os.Stat(target); err == nil {
		return id, nil
	}
	var compressed bytes.Buffer
	w := zlib.NewWriter(&compressed)
	if _, err := w.Write(object); err != nil {
		return "", err
	}
	if err := w.Close(); err != nil {
		return "", err
	}
	if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
		return "", err
	}
	return id, os.WriteFile(target, compressed.Bytes(), 0o444)
}

// TestWriteRepoMatchesGit commits a sample of fixtures both ways and
// compares the trees, so the direct writer cannot drift from `git add -A`.
func TestWriteRepoMatchesGit(t *testing.T) {
	t.Parallel()
	samples := [][]corpus.File{
		{{Path: "a.py", Data: []byte("x = 1\n")}, {Path: "a/b.py", Data: []byte("y\n")}, {Path: "a-b/c", Data: nil}, {Path: "a.b/d", Data: []byte("d")}},
		{{Path: "café/naïve.py", Data: []byte("pass\n")}, {Path: "Z.txt", Data: []byte("z")}, {Path: "deep/er/est/x.go", Data: []byte("package x\n")}},
		{{Path: ".graphignore", Data: []byte("gen/\n")}, {Path: "gen/x.py", Data: []byte("1\n")}, {Path: "crlf.cs", Data: []byte("class A {}\r\n")}},
		nil,
	}
	fixtures := listFixtures(t)
	for i := 0; i < len(fixtures); i += 97 {
		data, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(fixtures[i])+".fixture"))
		if err != nil {
			t.Fatal(err)
		}
		files, err := corpus.Parse(data)
		if err != nil {
			t.Fatal(err)
		}
		if !needsGit(files) && (runtime.GOOS != "windows" || allWindowsSafe(files)) {
			samples = append(samples, files)
		}
	}
	for i, files := range samples {
		direct, viaGit := t.TempDir(), t.TempDir()
		if err := corpus.WriteDir(direct, files); err != nil {
			t.Fatal(err)
		}
		if err := corpus.WriteDir(viaGit, files); err != nil {
			t.Fatal(err)
		}
		if err := writeRepo(direct, files); err != nil {
			t.Fatal(err)
		}
		git(t, viaGit, "init", "-q", ".")
		git(t, viaGit, "add", "-A")
		git(t, viaGit, "commit", "-q", "--allow-empty", "-m", "fixture")
		want := git(t, viaGit, "rev-parse", "HEAD^{tree}")
		if got := git(t, direct, "rev-parse", "HEAD^{tree}"); got != want {
			t.Errorf("sample %d: direct tree %s, Git committed %s", i, got, want)
		}
		// The direct repository has no index; only its objects must be sound.
		git(t, direct, "fsck", "--strict", "--no-dangling")
	}
	if len(samples) < 15 {
		t.Fatalf("only %d samples compared", len(samples))
	}
}
