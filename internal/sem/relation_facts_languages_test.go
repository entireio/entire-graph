package sem

import (
	"bytes"
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"testing"
)

// Reuse the maintained language matrix and graph fixtures, so new supported
// syntax joins the differential oracle without a second set of copied samples.
func relationFactsCorpus(t testing.TB) map[string]string {
	t.Helper()
	sources := map[string]string{}
	for _, root := range []string{"testdata/langmatrix", "testdata/fixtures"} {
		err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			// Honor compound suffixes such as .blade.php before deciding
			// whether the generic call scanner handles this fixture.
			spec, ok := languageForPath(path)
			if entry.IsDir() || !ok || !callExtractionLanguage(spec.language) {
				return nil
			}
			content, err := os.ReadFile(path)
			if err != nil {
				return err
			}
			sources[path] = string(content)
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
	}
	return sources
}

// Check the complete ordered stream on the full multilingual corpus.
func TestRelationFactsAllLanguageRelationsMatchReference(t *testing.T) {
	repo := t.TempDir()
	for path, source := range relationFactsCorpus(t) {
		target := filepath.Join(repo, path)
		if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(target, []byte(source), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	assertCompanionRelationOrder(t, repo)
}

func assertCompanionRelationOrder(t *testing.T, repo string) {
	t.Helper()
	for _, profile := range []Profile{ProfileFull, ProfileFast, ProfileSyntaxOnly} {
		t.Run(string(profile), func(t *testing.T) {
			var reference []byte
			for _, workers := range []int{1, 8} {
				snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile, Workers: workers})
				if err != nil {
					t.Fatal(err)
				}
				if len(snap.Relations) == 0 {
					t.Fatal("empty relation stream")
				}
				var out bytes.Buffer
				encoder := json.NewEncoder(&out)
				for _, r := range snap.Relations {
					if err := encoder.Encode(r); err != nil {
						t.Fatal(err)
					}
				}
				for _, failure := range snap.Header.PartialFailures {
					if err := encoder.Encode(failure); err != nil {
						t.Fatal(err)
					}
				}
				if reference == nil {
					reference = out.Bytes()
				} else if !bytes.Equal(reference, out.Bytes()) {
					t.Fatal(firstParallelMatrixDifference(reference, out.Bytes()))
				}
			}
		})
	}
}
