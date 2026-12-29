package cli

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Exercise real Git, the provider and the wire encoders together. A sorted
// in-memory snapshot alone cannot catch reordered records, an accidental
// second build, or a different header on the first export after index.
func TestIndexWarmsRecordStreams(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Index Test")
	git(t, repo, "config", "user.email", "index@example.invalid")
	write(t, repo, "a.go", "package sample\nfunc First() int { return Second() }\n")
	write(t, repo, "b.go", "package sample\nfunc Second() int { return 2 }\n")
	write(t, repo, "event.py", "def emit_event(value):\n    print(value)\n")
	write(t, repo, "routes.ts", "function show() {}\nrouter.get('/events', show)\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "sample")
	for _, profile := range []string{"syntax-only", "fast", "full"} {
		t.Run(profile, func(t *testing.T) {
			cache := t.TempDir()
			run := func(wantBuilds int, args ...string) (string, string) {
				t.Helper()
				var out, stderr bytes.Buffer
				calls := 0
				err := Run(t.Context(), Options{
					Version: "index-reuse-test",
					Env:     EntireEnv{RepoRoot: repo, PluginDataDir: cache},
					Stdout:  &out, Stderr: &stderr,
					streamSnapshot: streamMarkingSummary(false, &calls),
				}, append(args, "--repo", repo, "--profile", profile))
				if err != nil || calls != wantBuilds {
					t.Fatalf("%v: builds=%d, want %d, err=%v, stderr=%s", args, calls, wantBuilds, err, stderr.String())
				}
				return out.String(), stderr.String()
			}
			run(0, "index", "--format", "json")
			for _, args := range [][]string{
				{"edges"}, {"symbols"}, {"snapshot"}, {"edges", "--relation", "DEFINES"},
				{"snapshot", "--format", "compact-ndjson"},
			} {
				want, _ := run(1, append(args, "--no-cache")...)
				got, progress := run(0, append(args, "--progress")...)
				if !strings.Contains(progress, "phase=cache-hit source=index") || strings.Contains(progress, "phase=parse") {
					t.Fatalf("%v: missing cache hit or unexpected parse: %s", args, progress)
				}
				if got != want || got == "" {
					t.Fatalf("%v changed stream on replay\nwant %s\ngot %s", args, want, got)
				}
			}
			run(1, "edges", "--worktree")
			// The captured ignore bytes are part of both cache keys. A miss
			// should populate only the ordinary records stream for this policy.
			policy := filepath.Join(t.TempDir(), "ignore")
			if err := os.WriteFile(policy, []byte("routes.ts\n"), 0600); err != nil {
				t.Fatal(err)
			}
			cold, _ := run(1, "edges", "--ignore-file", policy)
			got, progress := run(0, "edges", "--ignore-file", policy, "--progress")
			if !strings.Contains(progress, "phase=cache-hit source=records") || got != cold || strings.Contains(got, "routes.ts") {
				t.Fatalf("record cache crossed ignore policies or did not report its hit: %s", progress)
			}
		})
	}
}

// The lean stream header must describe the same child commits as the index,
// including a submodule whose working checkout has advanced past its pin.
func TestIndexReplayPreservesSelectedCheckouts(t *testing.T) {
	repo, pin, named := checkoutFixture(t)
	cache := t.TempDir()
	run := func(args ...string) (string, string) {
		t.Helper()
		var out, stderr bytes.Buffer
		args = append(args, "--repo", repo, "--cache-dir", cache, "--profile", "full", "--submodules", "--nested-repo", "parts/first")
		if err := Run(t.Context(), Options{Stdout: &out, Stderr: &stderr}, args); err != nil {
			t.Fatalf("%v: %v, stderr=%s", args, err, stderr.String())
		}
		return out.String(), stderr.String()
	}
	run("index", "--head", "--format", "json")
	want, _ := run("snapshot", "--no-cache")
	header, _, _ := strings.Cut(want, "\n")
	if !strings.Contains(header, pin) || !strings.Contains(header, named) {
		t.Fatalf("uncached header missing selected commits: %s", header)
	}
	got, progress := run("snapshot", "--progress")
	if !strings.Contains(progress, "phase=cache-hit source=index") || got != want {
		gotHeader, _, _ := strings.Cut(got, "\n")
		t.Fatalf("indexed snapshot differs from selected source: %s\nwant header %s\ngot header %s", progress, header, gotHeader)
	}
}

// Changing a pair of files and reverting the edit restores the indexed
// tree at a new commit with different FILE_CHANGES_WITH evidence.
func TestIndexReplayRefreshesHistoryAtSameTree(t *testing.T) {
	repo, cache := t.TempDir(), t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Index Test")
	git(t, repo, "config", "user.email", "index@example.invalid")
	commitPair := func(value string) {
		for _, file := range []string{"a", "b"} {
			write(t, repo, file+".go", "package p\nfunc "+file+"() int { return "+value+" }\n")
		}
		git(t, repo, "add", ".")
		git(t, repo, "commit", "-qm", "Set value "+value)
	}
	run := func(args ...string) (string, string) {
		t.Helper()
		var out, stderr bytes.Buffer
		if err := Run(t.Context(), Options{Version: "index-history", Env: EntireEnv{RepoRoot: repo, PluginDataDir: cache}, Stdout: &out, Stderr: &stderr}, append(args, "--repo", repo, "--profile", "full")); err != nil {
			t.Fatal(err)
		}
		return out.String(), stderr.String()
	}
	commitPair("1")
	run("index")
	before, _ := run("snapshot", "--no-cache")
	commitPair("2")
	commitPair("1")
	want, _ := run("snapshot", "--no-cache")
	if !strings.Contains(want, `"type":"FILE_CHANGES_WITH"`) || strings.Contains(before, `"type":"FILE_CHANGES_WITH"`) {
		t.Fatal("fixture must change the history edges")
	}
	got, progress := run("snapshot", "--progress")
	if !strings.Contains(progress, "phase=cache-hit source=index") || got != want {
		t.Fatalf("same-tree history mismatch: %s\nwant %s\ngot %s", progress, want, got)
	}
}
