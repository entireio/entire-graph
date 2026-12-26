package corpus

import (
	"bytes"
	"os"
	"path/filepath"
	"strconv"
	"testing"
)

func TestArchiveRoundTripIsByteExact(t *testing.T) {
	files := []File{
		{Path: "b/plain.py", Data: []byte("def f():\n    pass\n")},
		{Path: "a/no-final-newline.go", Data: []byte("package a")},
		{Path: "empty.txt", Data: nil},
		{Path: "crlf.cs", Data: []byte("class A {}\r\n")},
		{Path: "latin1.py", Data: []byte("# caf\xe9\n")},
		{Path: "utf16.java", Data: []byte{0xff, 0xfe, 'c', 0, '\n', 0}},
		// Composed, so this source holds no key marker either.
		{Path: "key.pem", Data: []byte("-----BEGIN RSA " + "PRIVATE KEY-----\nabc\n")},
		{Path: "header-lookalike.md", Data: []byte("file \"x\" 3\nabc\n")},
		{Path: "odd \"name\"\nwith newline.py", Data: []byte("x = 1\n")},
		{Path: "long.bin", Data: bytes.Repeat([]byte{0, 1, 2, 3}, 100)},
	}
	data, err := Format(files)
	if err != nil {
		t.Fatal(err)
	}
	got, err := Parse(data)
	if err != nil {
		t.Fatalf("parse: %v\n%s", err, data)
	}
	if len(got) != len(files) {
		t.Fatalf("got %d files, want %d", len(got), len(files))
	}
	want := map[string][]byte{}
	for _, f := range files {
		want[f.Path] = f.Data
	}
	for _, f := range got {
		if !bytes.Equal(f.Data, want[f.Path]) {
			t.Errorf("%q: got %q, want %q", f.Path, f.Data, want[f.Path])
		}
	}
	again, err := Format(got)
	if err != nil || !bytes.Equal(again, data) {
		t.Fatalf("re-encoding is not stable (err %v)", err)
	}
	// Plain text stays readable; everything else is encoded.
	for _, plain := range []string{"file \"b/plain.py\" 18\n", "file \"header-lookalike.md\" 15\n"} {
		if !bytes.Contains(data, []byte(plain)) {
			t.Errorf("archive lacks plain entry %q", plain)
		}
	}
	for _, encoded := range []string{"crlf.cs", "latin1.py", "utf16.java", "key.pem", "long.bin"} {
		if !bytes.Contains(data, []byte(encoded+"\" ")) || bytes.Contains(data, []byte("PRIVATE"+" KEY")) {
			t.Errorf("%s: want a base64 entry and no private-key marker in the archive", encoded)
		}
	}
}

func TestArchiveRefusesPathsOutsideTheFixture(t *testing.T) {
	for _, name := range []string{"", "/etc/passwd", "../up", "a/../../up", "a//b", "./a", `a\b`, ".git/config", "sub/.git/HEAD", ".GIT/hooks/pre-commit", "sub/.Git/HEAD"} {
		if _, err := Format([]File{{Path: name, Data: []byte("x")}}); err == nil {
			t.Errorf("Format accepted %q", name)
		}
		archive := archiveMagic + "file " + strconv.Quote(name) + " 1\nx\n"
		if _, err := Parse([]byte(archive)); err == nil {
			t.Errorf("Parse accepted %q", name)
		}
	}
	// Control: an ordinary nested path is accepted.
	if _, err := Parse([]byte(archiveMagic + "file \"src/.github/a.yml\" 1\nx\n")); err != nil {
		t.Errorf("Parse refused an ordinary path: %v", err)
	}
}

func TestArchiveRejectsMalformedInput(t *testing.T) {
	for name, archive := range map[string]string{
		"no magic":         "file \"a\" 1\nx\n",
		"short content":    archiveMagic + "file \"a\" 5\nx\n",
		"missing newline":  archiveMagic + "file \"a\" 1\nxy",
		"bad count":        archiveMagic + "file \"a\" -1\n\n",
		"duplicate":        archiveMagic + "file \"a\" 1\nx\nfile \"a\" 1\nx\n",
		"bad base64":       archiveMagic + "file \"a\" 1 base64\n!!!!\n",
		"base64 size":      archiveMagic + "file \"a\" 2 base64\neA==\n",
		"unknown encoding": archiveMagic + "file \"a\" 1 hex\n78\n",
		"unquoted name":    archiveMagic + "file a 1\nx\n",
	} {
		if _, err := Parse([]byte(archive)); err == nil {
			t.Errorf("%s: Parse accepted %q", name, archive)
		}
	}
}

func TestReadDirAndWriteDirMirrorEachOther(t *testing.T) {
	src := t.TempDir()
	want := []File{
		{Path: ".gitignore", Data: []byte("*.log\n")},
		{Path: "pkg/mod.py", Data: []byte("x = 1\n")},
	}
	if err := WriteDir(src, want); err != nil {
		t.Fatal(err)
	}
	// A nested .git directory is never part of a fixture.
	if err := os.MkdirAll(filepath.Join(src, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(src, ".git", "HEAD"), []byte("ref"), 0o644); err != nil {
		t.Fatal(err)
	}
	got, err := ReadDir(src)
	if err != nil {
		t.Fatal(err)
	}
	a, _ := Format(want)
	b, _ := Format(got)
	if !bytes.Equal(a, b) {
		t.Fatalf("ReadDir returned\n%s\nwant\n%s", b, a)
	}
}
