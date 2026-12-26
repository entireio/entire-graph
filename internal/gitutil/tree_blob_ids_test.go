package gitutil

import (
	"fmt"
	"os/exec"
	"reflect"
	"strings"
	"testing"
)

func TestBoundedRegularBlobs(t *testing.T) {
	for _, format := range []string{"sha1", "sha256"} {
		t.Run(format, func(t *testing.T) {
			repo := t.TempDir()
			if out, err := exec.Command("git", "init", "--object-format="+format, repo).CombinedOutput(); err != nil {
				t.Skipf("Git lacks %s: %v %s", format, err, out)
			}
			run := func(input string, args ...string) string {
				t.Helper()
				cmd := exec.Command("git", args...)
				cmd.Dir = repo
				cmd.Stdin = strings.NewReader(input)
				out, err := cmd.CombinedOutput()
				if err != nil {
					t.Fatalf("git %v: %v %s", args, err, out)
				}
				return strings.TrimSpace(string(out))
			}
			blob := run("abc", "hash-object", "-w", "--stdin")
			// mktree creates the unusual paths and a gitlink without relying
			// on the host filesystem's filename or symlink support.
			input := fmt.Sprintf("100644 blob %[1]s\tx\ty\x00100755 blob %[1]s\tx\ny\x00120000 blob %[1]s\tlink\x00160000 commit %[2]s\tmodule\x00", blob, strings.Repeat("a", len(blob)))
			tree := run(input, "mktree", "--missing", "-z")
			got, err := BoundedRegularBlobs(t.Context(), repo, tree)
			want := map[string]RegularBlob{"x\ty": {ID: blob, Size: 3}, "x\ny": {ID: blob, Size: 3}}
			if err != nil || !reflect.DeepEqual(got, want) {
				t.Fatalf("got %v err=%v, want %v", got, err, want)
			}
		})
	}
}

func TestBoundedRegularBlobsRejectsMalformedRecords(t *testing.T) {
	id := strings.Repeat("a", 40)
	valid := "100644 blob " + id + " 3\tfile.go"
	blobs := map[string]RegularBlob{}
	if !addRegularBlob(blobs, 40, valid) {
		t.Fatal("valid blob rejected")
	}
	for _, record := range []string{
		valid, "bad", "100644 blob " + id + " -1\tother", "100644 blob " + id + " 3\t../other",
		"100644 blob abc 3\tother", "100644 blob " + strings.Repeat("z", 40) + " 3\tother",
		"100644 commit " + id + " 3\tother", "160000 blob " + id + " 3\tother",
	} {
		if addRegularBlob(blobs, 40, record) {
			t.Errorf("accepted duplicate or malformed row %q", record)
		}
	}
}

func TestRegularBlobsAtListsOnlyRequestedRegularFiles(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.go", "package a\n")
	write(t, repo, "dir/b.go", "package b\n")
	write(t, repo, "dir/[x].go", "package x\n")
	write(t, repo, "other.go", "package other\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "base")
	tree := gitOutput(t, repo, "rev-parse", "HEAD^{tree}")

	blobs, err := RegularBlobsAt(t.Context(), repo, tree, []string{"a.go", "dir/b.go", "dir/[x].go", "dir", "absent.go"})
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]RegularBlob{
		"a.go":       {ID: gitOutput(t, repo, "rev-parse", "HEAD:a.go"), Size: 10},
		"dir/b.go":   {ID: gitOutput(t, repo, "rev-parse", "HEAD:dir/b.go"), Size: 10},
		"dir/[x].go": {ID: gitOutput(t, repo, "rev-parse", "HEAD:dir/[x].go"), Size: 10},
	}
	if !reflect.DeepEqual(blobs, want) {
		t.Fatalf("RegularBlobsAt = %#v, want %#v (no directory, absent or unrequested path)", blobs, want)
	}

	// From a subdirectory, paths are relative to it.
	blobs, err = RegularBlobsAt(t.Context(), repo+"/dir", tree, []string{"b.go"})
	if err != nil {
		t.Fatal(err)
	}
	if got := blobs["b.go"].ID; got != want["dir/b.go"].ID || len(blobs) != 1 {
		t.Fatalf("RegularBlobsAt from dir = %#v, want b.go only", blobs)
	}
}
