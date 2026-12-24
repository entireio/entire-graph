package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// TestQueryRanksAsIfAnnotationTypesWereAbsent pins that Java annotation types,
// now symbols of kind "annotation" with edges from what they annotate, never
// move a search answer. testdata/search-annotation-types/main-results.json is
// the `results` array the build before them returned for each profile and
// query, with marker files such as lombok's NonNull beside the handler that
// implements them. Candidates, order and scores must match exactly.
func TestQueryRanksAsIfAnnotationTypesWereAbsent(t *testing.T) {
	t.Parallel()
	data, err := os.ReadFile(filepath.Join("testdata", "search-annotation-types", "main-results.json"))
	if err != nil {
		t.Fatal(err)
	}
	var want map[string]any
	if err := json.Unmarshal(data, &want); err != nil {
		t.Fatal(err)
	}
	// The directory name is the repository key inside every symbol ID.
	repo := filepath.Join(t.TempDir(), "repo")
	root := filepath.Join("testdata", "search-annotation-types", "repo")
	err = filepath.WalkDir(root, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		content, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		// A Windows checkout can turn the fixture's line endings into CRLF.
		write(t, repo, filepath.ToSlash(rel), strings.ReplaceAll(string(content), "\r\n", "\n"))
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Query Test")
	git(t, repo, "config", "user.email", "query@example.invalid")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	for key, results := range want {
		profile, query, _ := strings.Cut(key, "|")
		var out bytes.Buffer
		err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "query-test", Stdout: &out},
			[]string{"query", "--query", query, "--profile", profile, "--format", "json", "--no-cache"})
		if err != nil {
			t.Fatalf("%s: %v", key, err)
		}
		var got struct {
			Results any `json:"results"`
		}
		if err := json.Unmarshal(out.Bytes(), &got); err != nil {
			t.Fatalf("%s: %v\n%s", key, err, out.String())
		}
		if !reflect.DeepEqual(got.Results, results) {
			t.Errorf("%s: results moved: %s", key, firstResultDifference(got.Results, results))
		}
	}
}

// firstResultDifference names the first result field that differs.
func firstResultDifference(got, want any) string {
	gotList, _ := got.([]any)
	wantList, _ := want.([]any)
	if len(gotList) != len(wantList) {
		return fmt.Sprintf("%d results, want %d", len(gotList), len(wantList))
	}
	for i := range gotList {
		g, _ := gotList[i].(map[string]any)
		w, _ := wantList[i].(map[string]any)
		keys := map[string]bool{}
		for k := range g {
			keys[k] = true
		}
		for k := range w {
			keys[k] = true
		}
		for k := range keys {
			if !reflect.DeepEqual(g[k], w[k]) {
				return fmt.Sprintf("result %d %s = %v, want %v", i+1, k, g[k], w[k])
			}
		}
	}
	return "same fields"
}
