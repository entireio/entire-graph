package cli

import (
	"bytes"
	"encoding/json"
	"reflect"
	"testing"
)

func TestBodyOverlayLookupPaths(t *testing.T) {
	repo, cache := t.TempDir(), t.TempDir()
	git(t, repo, "init", "-q")
	write(t, repo, "producer.go", "package app\nfunc Producer(n int) int { return n }\n")
	write(t, repo, "consumer.go", "package app\nfunc Consumer(n int) int { return n + 1 }\n")
	write(t, repo, "root.go", "package app\nfunc Root(n int) int { return Consumer(n) }\n")
	git(t, repo, "add", ".")
	git(t, repo, "-c", "user.name=Graph", "-c", "user.email=graph@example.invalid", "commit", "-qm", "fixture")
	run := func(verb string, extra ...string) map[string]any {
		t.Helper()
		var stdout, stderr bytes.Buffer
		symbol := "Producer"
		if verb == "neighbors" {
			symbol = "Consumer"
		}
		args := []string{verb, "--repo", repo, "--symbol", symbol, "--format", "json", "--cache-dir", cache, "--profile", "full"}
		if verb == "neighbors" {
			args = append(args, "--direction", "both", "--depth", "2")
		}
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &stdout, Stderr: &stderr}, append(args, extra...))
		if err != nil {
			t.Fatalf("%v: %v %s", args, err, stderr.String())
		}
		var result map[string]any
		if err := json.Unmarshal(stdout.Bytes(), &result); err != nil {
			t.Fatal(err)
		}
		for _, key := range []string{"query_latency_ms", "index_latency_ms", "total_latency_ms", "index_cache_disabled"} {
			delete(result, key)
		}
		return result
	}
	run("neighbors", "--head")
	write(t, repo, "consumer.go", "package app\nfunc Consumer(n int) int {\n return Producer(n)\n}\n")
	for _, verb := range []string{"neighbors", "impact", "def"} {
		got := run(verb)
		stats, ok := got["worktree_overlay"].(map[string]any)
		if !ok || stats["files_reparsed"] != float64(1) || stats["files_reused"] != float64(2) {
			t.Fatalf("%s missing overlay: %v", verb, got)
		}
		delete(got, "worktree_overlay")
		fresh := run(verb, "--no-cache")
		if !reflect.DeepEqual(got, fresh) {
			t.Fatalf("%s differs: got %v fresh %v", verb, got, fresh)
		}
		data, err := json.Marshal(got)
		if err != nil {
			t.Fatal(err)
		}
		switch verb {
		case "neighbors":
			var response neighborResponse
			if err := json.Unmarshal(data, &response); err != nil {
				t.Fatal(err)
			}
			if len(response.Matches) != 1 || len(response.Matches[0].Paths) != 1 {
				t.Fatalf("neighbor matches: %+v", response.Matches)
			}
			path := response.Matches[0].Paths[0]
			if path.Caller.Name != "Root" || path.Focus.Name != "Consumer" || path.Callee.Name != "Producer" {
				t.Fatalf("neighbor path: %+v", path)
			}
		case "impact":
			var response impactResponse
			if err := json.Unmarshal(data, &response); err != nil {
				t.Fatal(err)
			}
			callers := response.Callers.Entries
			if response.Focus == nil || response.Focus.Name != "Producer" || len(callers) != 2 ||
				callers[0].Relation != "CALLS" || callers[0].Depth != 1 || callers[0].Endpoint.Name != "Consumer" ||
				callers[1].Relation != "CALLS" || callers[1].Depth != 2 || callers[1].Endpoint.Name != "Root" || callers[1].Via != "Consumer" {
				t.Fatalf("impact callers: %+v", response.Callers)
			}
		}
	}
}
