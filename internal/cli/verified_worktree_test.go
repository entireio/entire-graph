package cli

import (
	"bytes"
	"encoding/json"
	"reflect"
	"strings"
	"testing"
)

func TestVerifiedWorktreeLookupMatchesSource(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Graph Tests")
	git(t, repo, "config", "user.email", "tests@entire.local")
	const source = "package app\nfunc Target() {}\nfunc Caller() { Target() }\n"
	write(t, repo, "app.go", source)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "fixture")
	for _, verb := range []string{"def", "neighbors", "impact"} {
		t.Run(verb, func(t *testing.T) {
			cache := t.TempDir()
			lookup := func(wantHit bool, flags ...string) map[string]any {
				t.Helper()
				var out, stderr bytes.Buffer
				args := []string{verb, "--symbol", "Target", "--repo", repo, "--cache-dir", cache, "--profile", "full", "--format", "json"}
				err := Run(t.Context(), Options{Version: "test", Stdout: &out, Stderr: &stderr}, append(args, flags...))
				if err != nil {
					t.Fatalf("%v: %s", err, stderr.String())
				}
				var result map[string]any
				if err := json.Unmarshal(out.Bytes(), &result); err != nil {
					t.Fatal(err)
				}
				if result["index_cache_hit"] != wantHit {
					t.Fatalf("hit=%v, want %v", result["index_cache_hit"], wantHit)
				}
				delete(result, "index_cache_disabled") // --no-cache reports this explicitly.
				// next_steps carry --head into the commands they suggest, so the two
				// views differ there by design; the answers themselves must not.
				delete(result, "next_steps")
				for key := range result {
					if strings.HasSuffix(key, "_latency_ms") || key == "index_cache_hit" {
						delete(result, key)
					}
				}
				return result
			}
			write(t, repo, "app.go", source)
			head := lookup(false, "--head")
			if !reflect.DeepEqual(head, lookup(true)) {
				t.Fatal("verified lookup differs from --head")
			}
			write(t, repo, "app.go", "package app\nfunc Target() {}\n")
			got, fresh := lookup(false), lookup(false, "--no-cache")
			if !reflect.DeepEqual(got, fresh) {
				t.Fatal("dirty lookup differs from fresh worktree")
			}
		})
	}
}

func TestVerifiedWorktreeExplainProvenance(t *testing.T) {
	repo, cache := newDirtySourceViewRepo(t)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "synchronize")
	for _, format := range []string{"text", "json"} {
		lookup := func(extra ...string) string {
			args := []string{"explain", "--no-echo", "--format", format}
			return runSourceViewCommand(t, repo, cache, "./definition.go:3:1: undefined: InspectDefinition\n", append(args, extra...)...)
		}
		head := lookup("--head")
		if got := lookup(); got != head {
			t.Fatalf("verified explain %s differed from committed provenance: %s vs %s", format, got, head)
		}
		if fresh := lookup("--no-cache"); fresh == head {
			t.Fatalf("fresh explain %s omitted working-tree provenance", format)
		}
	}
}
