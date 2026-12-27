package sem

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func revisionTestGit(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@example.invalid", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@example.invalid")
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, out)
	}
	return strings.TrimSpace(string(out))
}

// A revision build reads that commit's tree, not HEAD's and not the working
// tree's, and refuses rather than falling back to either.
func TestBuildProviderSnapshotAtRevisionReadsThatCommit(t *testing.T) {
	repo := t.TempDir()
	revisionTestGit(t, repo, "init", "-q")
	write := func(content string) {
		if err := os.WriteFile(filepath.Join(repo, "a.go"), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("package a\n\nfunc Old() {}\n")
	revisionTestGit(t, repo, "add", ".")
	revisionTestGit(t, repo, "commit", "-qm", "old")
	first := revisionTestGit(t, repo, "rev-parse", "HEAD")
	write("package a\n\nfunc New() {}\n")
	revisionTestGit(t, repo, "commit", "-qam", "new")
	write("package a\n\nfunc Dirty() {}\n")

	names := func(snapshot ProviderSnapshot) string {
		var out []string
		for _, symbol := range snapshot.Symbols {
			if symbol.Kind == "function" {
				out = append(out, symbol.Name)
			}
		}
		return strings.Join(out, ",")
	}
	snapshot, err := BuildProviderSnapshotAtRevision(t.Context(), repo, "test", first, ProviderSnapshotOptions{Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	if got := names(snapshot); got != "Old" || snapshot.Header.Commit != first {
		t.Fatalf("revision build: functions %q, commit %s, want Old at %s", got, snapshot.Header.Commit, first)
	}
	// Control: HEAD's committed build reads the second commit.
	headSnapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	if got := names(headSnapshot); got != "New" {
		t.Fatalf("HEAD build: %q", got)
	}
	// An unknown revision is an error, not a HEAD or working-tree build.
	if _, err := BuildProviderSnapshotAtRevision(t.Context(), repo, "test", "no-such-revision", ProviderSnapshotOptions{}); err == nil {
		t.Fatal("unknown revision built a snapshot")
	}
	if _, err := BuildProviderSnapshotAtRevision(t.Context(), repo, "test", " ", ProviderSnapshotOptions{}); err == nil {
		t.Fatal("empty revision built a snapshot")
	}
	// prepareSource refuses a revision build asked to read the working tree.
	if _, err := prepareSource(t.Context(), repo, ProviderSnapshotOptions{Worktree: true, revision: first}); err == nil {
		t.Fatal("revision build read the working tree")
	}
}
