package sem

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestIndexExtractionAcrossCommitsAndBranches(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, dir := cacheTestRepo(t), t.TempDir()
	write(t, repo, "caller.go", "package app\ntype T struct{}\nfunc Identity[T any](v T) T { return v }\nvar Hook = Target\nfunc Caller() { Target() }\n")
	write(t, repo, "target.go", "package app\nfunc Target() {}\n")
	write(t, repo, "lib.ts", "export function greet() { return 1 }\n")
	ancestorTestCommit(t, repo, "base")
	git(t, repo, "branch", "alternate")
	var reused int
	index := func(force bool, want int, version string) []byte {
		t.Helper()
		opts := ProviderSnapshotOptions{Profile: ProfileFull, ForceRebuild: force, IndexFilesReused: &reused}
		snap, hit, err := PreindexProviderSnapshot(t.Context(), repo, version, opts, dir)
		if err != nil || hit || reused != want {
			t.Fatalf("force=%v hit=%v reused=%d want=%d err=%v", force, hit, reused, want, err)
		}
		data, err := json.Marshal(newCachedSearchSnapshot(version, snap.Header.Commit, snap.Header.Tree, opts, snap))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	index(false, 0, "test")
	// A declaration change changes resolution even in the unchanged caller.
	write(t, repo, "target.go", "package app\nfunc Renamed() {}\n")
	ancestorTestCommit(t, repo, "rename target")
	overlayEqual(t, index(false, 3, "test"), index(true, 0, "test"))
	git(t, repo, "checkout", "alternate")
	write(t, repo, "app.go", "package app\nfunc Alpha() { Target() }\nfunc Beta() {}\n")
	ancestorTestCommit(t, repo, "change caller on alternate")
	overlayEqual(t, index(false, 2, "test"), index(true, 0, "test"))
	index(false, 0, "other-version")
}

func TestIndexExtractionCorruptPack(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo, dir := cacheTestRepo(t), t.TempDir()
	var reused int
	opts := ProviderSnapshotOptions{Profile: ProfileFull, IndexFilesReused: &reused}
	run := func(want int) {
		t.Helper()
		_, hit, err := PreindexProviderSnapshot(t.Context(), repo, "test", opts, dir)
		if err != nil || hit || reused != want {
			t.Fatalf("hit=%v reused=%d want=%d err=%v", hit, reused, want, err)
		}
	}
	run(0)
	files, err := filepath.Glob(filepath.Join(dir, "extraction", "*", "*.pack.gz"))
	if err != nil || len(files) != 1 {
		t.Fatalf("packs=%v err=%v", files, err)
	}
	if err := os.WriteFile(files[0], []byte("truncated"), 0600); err != nil {
		t.Fatal(err)
	}
	write(t, repo, "new.go", "package app\nfunc Added() {}\n")
	ancestorTestCommit(t, repo, "after damage")
	run(0)
	write(t, repo, "other.go", "package app\nfunc Other() {}\n")
	ancestorTestCommit(t, repo, "after repair")
	run(2)
}
