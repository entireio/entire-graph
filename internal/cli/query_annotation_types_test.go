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
// implements them: "cold" without a cache, and "warm" from the second query
// against a cache directory, which reads the search store and its lazy graph.
// Candidates, order and scores must match exactly.
func TestQueryRanksAsIfAnnotationTypesWereAbsent(t *testing.T) {
	t.Parallel()
	queryRanksAsRecorded(t, "search-annotation-types")
}

// TestQueryRanksAsIfPythonFieldsWereAbsent is the same for the fields of
// Python classes. The classes of testdata/search-python-fields hold fields
// named like the questions, next to the methods that answer them.
func TestQueryRanksAsIfPythonFieldsWereAbsent(t *testing.T) {
	t.Parallel()
	queryRanksAsRecorded(t, "search-python-fields")
}

func queryRanksAsRecorded(t *testing.T, fixture string) {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("testdata", fixture, "main-results.json"))
	if err != nil {
		t.Fatal(err)
	}
	var want map[string]any
	if err := json.Unmarshal(data, &want); err != nil {
		t.Fatal(err)
	}
	repo := fixtureRepo(t, filepath.Join("testdata", fixture, "repo"), "repo")
	cache := t.TempDir()
	for key, results := range want {
		mode, rest, _ := strings.Cut(key, "|")
		profile, query, _ := strings.Cut(rest, "|")
		args := []string{"query", "--query", query, "--profile", profile, "--format", "json"}
		runs := 1
		if mode == "warm" {
			// The first query builds the cache variant, the second reads it.
			args = append(args, "--head", "--cache-dir", cache)
			runs = 2
		} else {
			args = append(args, "--no-cache")
		}
		var out bytes.Buffer
		for range runs {
			out.Reset()
			if err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "query-test", Stdout: &out}, args); err != nil {
				t.Fatalf("%s: %v", key, err)
			}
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
