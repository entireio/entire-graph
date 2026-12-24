package corpus_test

import (
	"bytes"
	"compress/zlib"
	"crypto/sha1"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"hash/crc32"
	"os"
	"path"
	"path/filepath"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// hasFile reports whether any file of the fixture has this base name.
func hasFile(files []corpus.File, base string) bool {
	for _, file := range files {
		if path.Base(file.Path) == base {
			return true
		}
	}
	return false
}

// needsGit reports whether committing these files needs Git itself: an
// ignore or attributes file changes what `git add -A` stores, and only Git
// applies those rules faithfully.
func needsGit(files []corpus.File) bool {
	return hasFile(files, ".gitignore") || hasFile(files, ".gitattributes")
}

// writeRepo creates dir/.git holding one commit of exactly these files, in
// a single pack, as `git init && git add -A && git commit` would commit them
// when there are no ignore or attributes files. Starting Git per fixture is
// most of the corpus's run time where a process start is slow.
func writeRepo(dir string, files []corpus.File) error {
	gitDir := filepath.Join(dir, ".git")
	if err := initRepo(gitDir); err != nil {
		return err
	}
	store := objectStore{}
	root := &treeNode{children: map[string]*treeNode{}}
	for _, file := range files {
		id := store.add("blob", file.Data)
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
	tree := root.write(store)
	const who = "fixture <fixture@example.invalid> 946684800 +0000"
	commit := store.add("commit", []byte(fmt.Sprintf("tree %s\nauthor %s\ncommitter %s\n\nfixture\n", tree, who, who)))
	if err := store.writePack(filepath.Join(gitDir, "objects", "pack")); err != nil {
		return err
	}
	return os.WriteFile(filepath.Join(gitDir, "refs", "heads", "main"), []byte(commit+"\n"), 0o644)
}

// initRepo writes the skeleton `git init` leaves, minus hooks and samples:
// an unborn main branch. The provider validates every directory of the Git
// metadata before trusting it, so fewer entries make each build cheaper.
func initRepo(gitDir string) error {
	for _, sub := range []string{"objects/pack", "refs/heads", "refs/tags"} {
		if err := os.MkdirAll(filepath.Join(gitDir, filepath.FromSlash(sub)), 0o755); err != nil {
			return err
		}
	}
	for name, content := range map[string]string{
		"HEAD":   "ref: refs/heads/main\n",
		"config": "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
	} {
		if err := os.WriteFile(filepath.Join(gitDir, name), []byte(content), 0o644); err != nil {
			return err
		}
	}
	return nil
}

type treeNode struct {
	blob     string
	children map[string]*treeNode
}

func (n *treeNode) write(store objectStore) string {
	type entry struct {
		name, sortKey, mode, id string
	}
	entries := make([]entry, 0, len(n.children))
	for name, child := range n.children {
		if child.children == nil {
			entries = append(entries, entry{name, name, "100644", child.blob})
			continue
		}
		// Git orders a subtree as if its name ended in a slash.
		entries = append(entries, entry{name, name + "/", "40000", child.write(store)})
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].sortKey < entries[j].sortKey })
	var body bytes.Buffer
	for _, e := range entries {
		raw, _ := hex.DecodeString(e.id)
		fmt.Fprintf(&body, "%s %s\x00", e.mode, e.name)
		body.Write(raw)
	}
	return store.add("tree", body.Bytes())
}

type gitObject struct {
	kind string
	data []byte
}

// objectStore collects a commit's objects by ID, to be written as one pack:
// two files instead of a directory per object.
type objectStore map[string]gitObject

func (s objectStore) add(kind string, data []byte) string {
	sum := sha1.Sum(append([]byte(fmt.Sprintf("%s %d\x00", kind, len(data))), data...))
	id := hex.EncodeToString(sum[:])
	s[id] = gitObject{kind, data}
	return id
}

// writePack writes the objects as an undeltified version 2 pack with its
// version 2 index (git's pack-format documentation).
func (s objectStore) writePack(packDir string) error {
	ids := make([]string, 0, len(s))
	for id := range s {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	types := map[string]byte{"commit": 1, "tree": 2, "blob": 3}
	var pack bytes.Buffer
	pack.WriteString("PACK")
	binary.Write(&pack, binary.BigEndian, uint32(2))
	binary.Write(&pack, binary.BigEndian, uint32(len(ids)))
	offsets := make([]uint32, len(ids))
	crcs := make([]uint32, len(ids))
	for i, id := range ids {
		object := s[id]
		start := pack.Len()
		offsets[i] = uint32(start)
		size := len(object.data)
		header := []byte{types[object.kind]<<4 | byte(size&15)}
		for size >>= 4; size > 0; size >>= 7 {
			header[len(header)-1] |= 0x80
			header = append(header, byte(size&0x7f))
		}
		pack.Write(header)
		w := zlib.NewWriter(&pack)
		if _, err := w.Write(object.data); err != nil {
			return err
		}
		if err := w.Close(); err != nil {
			return err
		}
		crcs[i] = crc32.ChecksumIEEE(pack.Bytes()[start:])
	}
	packSum := sha1.Sum(pack.Bytes())
	pack.Write(packSum[:])

	var idx bytes.Buffer
	idx.Write([]byte{0xff, 't', 'O', 'c'})
	binary.Write(&idx, binary.BigEndian, uint32(2))
	var fanout [256]uint32
	for _, id := range ids {
		first, _ := strconv.ParseUint(id[:2], 16, 8)
		for b := int(first); b < 256; b++ {
			fanout[b]++
		}
	}
	binary.Write(&idx, binary.BigEndian, fanout)
	for _, id := range ids {
		raw, _ := hex.DecodeString(id)
		idx.Write(raw)
	}
	binary.Write(&idx, binary.BigEndian, crcs)
	binary.Write(&idx, binary.BigEndian, offsets)
	idx.Write(packSum[:])
	idxSum := sha1.Sum(idx.Bytes())
	idx.Write(idxSum[:])

	name := filepath.Join(packDir, "pack-"+hex.EncodeToString(packSum[:]))
	if err := os.WriteFile(name+".pack", pack.Bytes(), 0o444); err != nil {
		return err
	}
	return os.WriteFile(name+".idx", idx.Bytes(), 0o444)
}

// TestWriteRepoMatchesGit commits a sample of fixtures, and every fixture
// with .gitignore files, both through commitFixture and through
// `git add -A && git commit`, and compares the trees.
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
	// Every fixture whose .gitignore files decide what is committed.
	for _, name := range fixtures {
		data, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".fixture"))
		if err != nil {
			t.Fatal(err)
		}
		files, err := corpus.Parse(data)
		if err != nil {
			t.Fatal(err)
		}
		if hasFile(files, ".gitignore") && (runtime.GOOS != "windows" || allWindowsSafe(files)) {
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
		commitFixture(t, direct, files)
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
	if len(samples) < 40 {
		t.Fatalf("only %d samples compared", len(samples))
	}
}
