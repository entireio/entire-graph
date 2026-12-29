package corpus_test

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/sem"
)

// The corpus golden covers full resolution. Check the same calls with the
// fast resolver, which can choose different targets and omits data flows.
func TestJuliaRecursionFastProfile(t *testing.T) {
	requireEngine(t)
	const name = "cases/julia-recursion"
	calls := readCallCases(t, []string{name})[name]
	if len(calls.want) == 0 {
		t.Fatalf("%s: missing call expectations", name)
	}
	data, err := os.ReadFile(filepath.FromSlash("testdata/" + name + ".fixture"))
	if err != nil {
		t.Fatal(err)
	}
	files, err := corpus.Parse(data)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	if err := corpus.WriteDir(dir, files); err != nil {
		t.Fatal(err)
	}
	snapshot, err := sem.BuildProviderSnapshotWithOptions(t.Context(), dir, "0.0.0-test", sem.ProviderSnapshotOptions{
		Worktree: true,
		Profile:  sem.ProfileFast,
	})
	if err != nil {
		t.Fatal(err)
	}
	if snapshot.Header.Profile != string(sem.ProfileFast) {
		t.Fatalf("got profile %q, want fast", snapshot.Header.Profile)
	}
	calls.check(t, name, snapshot)
}
