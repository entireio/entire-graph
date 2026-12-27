package cli

import (
	"bytes"
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// TestSnapshotOutputWritesTheRecordsItself closes the saved-snapshot flow the
// compact format exists for:
//
//	entire graph snapshot --format compact-ndjson --output graph.compact.ndjson
//	entire graph snapshot-query --input graph.compact.ndjson --symbol validateToken
//
// Saving it used to require a shell redirect, and the shell decides the
// encoding: Windows PowerShell 5.1's `>` is Out-File, whose default is
// UTF-16LE, so the documented flow produced a file the compact loader refuses.
// Nothing in this repository could fix that from the reading end -- a UTF-16
// artifact is UTF-16 all the way down -- so the writing end has to be able to
// produce the file without a shell in between.
//
// The bytes must be the ones stdout would have received, or `--output` would
// be a second, subtly different encoder. Both record paths are checked,
// because they write through different calls: the streaming encoder on a cache
// miss, and a single buffered write on a cache hit.
func TestSnapshotOutputWritesTheRecordsItself(t *testing.T) {
	t.Parallel()
	repo := truncatedSnapshotRepo(t)

	run := func(t *testing.T, cacheDir string, calls *int, extra ...string) (string, string) {
		t.Helper()
		var stdout, stderr bytes.Buffer
		args := append([]string{"snapshot", "--format", "compact-ndjson", "--repo", repo, "--cache-dir", cacheDir}, extra...)
		if err := Run(t.Context(), Options{
			Env:            EntireEnv{RepoRoot: repo},
			Stdout:         &stdout,
			Stderr:         &stderr,
			streamSnapshot: streamMarkingSummary(false, calls),
		}, args); err != nil {
			t.Fatalf("%v: %v (stderr %q)", args, err, stderr.String())
		}
		return stdout.String(), stderr.String()
	}

	warm := t.TempDir()
	calls := 0

	// What a redirect would have captured, and the entry the next run hits.
	redirected, _ := run(t, warm, &calls)
	if redirected == "" {
		t.Fatal("non-vacuity: the snapshot wrote nothing to stdout, so comparing against it proves nothing")
	}
	if calls != 1 {
		t.Fatalf("the first run should have built the snapshot once, not %d time(s)", calls)
	}

	// Three destinations, because the records reach three different writers:
	// one buffered write on a cache hit, a tee into the cache entry on a miss,
	// and the bare streaming encoder when there is no cache at all. A flag
	// that reaches only two of them is a flag that silently keeps printing.
	for _, tc := range []struct {
		name      string
		cacheDir  string
		extra     []string
		wantCalls int
	}{
		{name: "served from the cache", cacheDir: warm, wantCalls: 1},
		{name: "built by the streaming encoder, teed into the cache", cacheDir: t.TempDir(), wantCalls: 2},
		{name: "built with no cache at all", cacheDir: t.TempDir(), extra: []string{"--no-cache"}, wantCalls: 3},
	} {
		t.Run(tc.name, func(t *testing.T) {
			saved := filepath.Join(t.TempDir(), "graph.compact.ndjson")
			stdout, _ := run(t, tc.cacheDir, &calls, append([]string{"--output", saved}, tc.extra...)...)
			if stdout != "" {
				t.Fatalf("--output must take the records off stdout, got %d byte(s) there", len(stdout))
			}
			if calls != tc.wantCalls {
				t.Fatalf("stream calls = %d, want %d: this case did not exercise the path it names", calls, tc.wantCalls)
			}
			written, err := os.ReadFile(saved)
			if err != nil {
				t.Fatal(err)
			}
			if string(written) != redirected {
				t.Fatalf("--output wrote %d byte(s), a redirect of the same command wrote %d; they must be the same artifact", len(written), len(redirected))
			}

			// The whole point of the file: the query reads it back.
			var queryOut, queryErr bytes.Buffer
			if err := Run(t.Context(), Options{
				Env:    EntireEnv{RepoRoot: repo},
				Stdout: &queryOut,
				Stderr: &queryErr,
			}, []string{"snapshot-query", "--input", saved, "--symbol", "validateToken"}); err != nil {
				t.Fatalf("snapshot-query on the saved file: %v (stderr %q)", err, queryErr.String())
			}
			if !strings.Contains(queryOut.String(), "validateToken") {
				t.Fatalf("the saved snapshot did not answer for its own symbol: %q", queryOut.String())
			}
		})
	}
}

// TestSnapshotOutputRefusalsLeaveNoFile pins the two things a destination flag
// gets wrong. A rejected invocation must not have touched the path already --
// os.Create truncates, so opening it before the flags are judged would empty
// yesterday's snapshot on a typo -- and a path that cannot be created has to
// say so as itself rather than as some later failure.
func TestSnapshotOutputRefusalsLeaveNoFile(t *testing.T) {
	t.Parallel()
	repo := truncatedSnapshotRepo(t)

	run := func(args ...string) error {
		var stdout, stderr bytes.Buffer
		return Run(t.Context(), Options{
			Env:    EntireEnv{RepoRoot: repo},
			Stdout: &stdout,
			Stderr: &stderr,
		}, args)
	}

	t.Run("a rejected flag combination does not truncate the destination", func(t *testing.T) {
		saved := filepath.Join(t.TempDir(), "graph.compact.ndjson")
		if err := os.WriteFile(saved, []byte("yesterday's snapshot\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		// compact-ndjson is whole-snapshot only, so --to is refused.
		err := run("snapshot", "--format", "compact-ndjson", "--to", "validateToken", "--repo", repo, "--output", saved)
		if err == nil {
			t.Fatal("a targeted compact snapshot must still be refused")
		}
		kept, readErr := os.ReadFile(saved)
		if readErr != nil {
			t.Fatalf("the destination was removed by a refused command: %v", readErr)
		}
		if string(kept) != "yesterday's snapshot\n" {
			t.Fatalf("a refused command truncated the destination: %q", string(kept))
		}
	})

	t.Run("a path that cannot be created is named", func(t *testing.T) {
		blocked := filepath.Join(t.TempDir(), "file")
		if err := os.WriteFile(blocked, []byte("keep"), 0o600); err != nil {
			t.Fatal(err)
		}
		err := run("snapshot", "--format", "compact-ndjson", "--repo", repo, "--output", filepath.Join(blocked, "graph.compact.ndjson"))
		if err == nil || !strings.Contains(err.Error(), "--output") {
			t.Fatalf("the failure must name the flag that caused it: %v", err)
		}
		assertVictimIntact(t, blocked, "keep")
	})

	t.Run("rejected options do not create parents", func(t *testing.T) {
		for _, args := range [][]string{{"snapshot", "--profile", "invalid"}, {"symbols", "--to", "validateToken"}} {
			parent := filepath.Join(t.TempDir(), "missing")
			path := filepath.Join(parent, "nested", "out.ndjson")
			err := run(append(args, "--repo", repo, "--format", "ndjson", "--no-cache", "--output", path)...)
			if err == nil || !strings.Contains(err.Error(), args[1]) {
				t.Fatalf("expected %v to be refused, got %v", args, err)
			}
			if _, err := os.Stat(parent); !errors.Is(err, fs.ErrNotExist) {
				t.Errorf("%v touched the output directory: %v", args, err)
			}
		}
	})

	t.Run("a writable directory does not authorize replacing a read-only file", func(t *testing.T) {
		dir := t.TempDir()
		path := filepath.Join(dir, "saved.ndjson")
		write(t, dir, "saved.ndjson", "keep")
		before := markOutputTime(t, path)
		if err := os.Chmod(path, 0o444); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.Chmod(path, 0o600) })
		err := run("snapshot", "--repo", repo, "--format", "ndjson", "--no-cache", "--output", path)
		if !errors.Is(err, fs.ErrPermission) {
			t.Errorf("expected a permission error, got %v", err)
		}
		assertVictimIntact(t, path, "keep")
		assertOutputUnchanged(t, path, before)
	})

	t.Run("the flag requires a value", func(t *testing.T) {
		if _, _, err := parseProviderFlags([]string{"--output"}); err == nil || !strings.Contains(err.Error(), "--output requires a value") {
			t.Fatalf("a trailing --output must be refused: %v", err)
		}
	})
}

func TestSnapshotOutputPublication(t *testing.T) {
	repo := truncatedSnapshotRepo(t)
	cache := t.TempDir()
	path := filepath.Join(t.TempDir(), "new", "nested", "snapshot.ndjson")
	run := func(extra ...string) error {
		args := []string{"snapshot", "--repo", repo, "--format", "ndjson", "--cache-dir", cache, "--output", path}
		return Run(t.Context(), Options{Version: "test", Stdout: &bytes.Buffer{}}, append(args, extra...))
	}
	if err := run(); err != nil {
		t.Fatalf("create missing output parents: %v", err)
	}
	before := markOutputTime(t, path)
	if err := run(); err != nil {
		t.Fatal(err)
	}
	assertOutputUnchanged(t, path, before)
	if err := run("--profile", "invalid"); err == nil {
		t.Fatal("invalid profile unexpectedly succeeded")
	}
	assertOutputUnchanged(t, path, before)

	contents, err := os.ReadFile(path)
	if err != nil || len(contents) == 0 {
		t.Fatalf("missing initial records: %v", err)
	}
	previous := filepath.Join(filepath.Dir(path), "previous")
	if err := os.Link(path, previous); err != nil {
		t.Fatal(err)
	}
	// Same length, different last byte. A size-only check would miss it.
	changed := bytes.Clone(contents)
	changed[len(changed)-1] ^= 1
	if err := os.WriteFile(path, changed, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := run(); err != nil {
		t.Fatal(err)
	}
	assertVictimIntact(t, previous, string(changed))
	assertVictimIntact(t, path, string(contents))
}

func TestRecordOutputProducerFailure(t *testing.T) {
	repo := truncatedSnapshotRepo(t)
	dir := t.TempDir()
	path := filepath.Join(dir, "records.ndjson")
	write(t, dir, "records.ndjson", "keep")
	before := markOutputTime(t, path)
	failure := errors.New("snapshot producer stopped")
	for _, started := range []bool{false, true} {
		opts := Options{Stdout: &bytes.Buffer{}, streamSnapshot: func(_ context.Context, _, _ string, _ sem.ProviderSnapshotOptions, emit func(any) error) error {
			if started {
				if err := emit(sem.SnapshotHeader{}); err != nil {
					return err
				}
			}
			return failure
		}}
		args := []string{"snapshot", "--repo", repo, "--no-cache"}
		stdoutErr := Run(t.Context(), opts, args)
		fileErr := Run(t.Context(), opts, append(args, "--output", path))
		if stdoutErr != failure || fileErr != stdoutErr {
			t.Errorf("emitted=%t: stdout=%v file=%v", started, stdoutErr, fileErr)
		}
		assertVictimIntact(t, path, "keep")
		assertOutputUnchanged(t, path, before)
	}
}

func TestSnapshotOutputDiscardsPartialStream(t *testing.T) {
	repo := truncatedSnapshotRepo(t)
	dir := t.TempDir()
	saved := filepath.Join(dir, "snapshot.ndjson")
	failure := errors.New("stop after the first record")
	for _, exists := range []bool{false, true} {
		const previous = "earlier snapshot\n"
		if exists {
			if err := os.WriteFile(saved, []byte(previous), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		err := Run(t.Context(), Options{
			Stdout: &bytes.Buffer{},
			streamSnapshot: func(_ context.Context, _, _ string, _ sem.ProviderSnapshotOptions, emit func(any) error) error {
				if err := emit(sem.SnapshotHeader{}); err != nil {
					return err
				}
				if exists {
					assertVictimIntact(t, saved, previous)
				} else if _, err := os.Stat(saved); !os.IsNotExist(err) {
					t.Fatalf("partial output became visible: %v", err)
				}
				return failure
			},
		}, []string{"snapshot", "--repo", repo, "--format", "ndjson", "--output", saved, "--no-cache"})
		if !errors.Is(err, failure) {
			t.Fatalf("stream error lost: %v", err)
		}
		want := 0
		if exists {
			assertVictimIntact(t, saved, previous)
			want = 1
		}
		if entries, err := os.ReadDir(dir); err != nil || len(entries) != want {
			t.Fatalf("failed stream left files: %v, %v", entries, err)
		}
	}
}

func TestSnapshotOutputFailureCleansCreatedParents(t *testing.T) {
	repo := truncatedSnapshotRepo(t)
	failure := errors.New("producer stopped")
	for _, base := range []string{repo, t.TempDir()} {
		for _, keep := range []bool{false, true} {
			parent := filepath.Join(base, "missing")
			dir := filepath.Join(parent, "nested")
			path := filepath.Join(dir, "records")
			err := Run(t.Context(), Options{
				Stdout: &bytes.Buffer{},
				streamSnapshot: func(_ context.Context, _, _ string, _ sem.ProviderSnapshotOptions, emit func(any) error) error {
					if err := emit(sem.SnapshotHeader{}); err != nil {
						return err
					}
					if keep {
						write(t, dir, "other", "keep")
					}
					return failure
				},
			}, []string{"snapshot", "--repo", repo, "--format", "ndjson", "--output", path, "--no-cache"})
			if !errors.Is(err, failure) {
				t.Fatalf("stream error lost: %v", err)
			}
			if keep {
				assertVictimIntact(t, filepath.Join(dir, "other"), "keep")
				if entries, err := os.ReadDir(dir); err != nil || len(entries) != 1 {
					t.Fatalf("unexpected files after failure: %v, %v", entries, err)
				}
			} else if _, err := os.Stat(parent); !errors.Is(err, fs.ErrNotExist) {
				t.Errorf("failed stream left %s: %v", parent, err)
			}
		}
	}
}

func TestSnapshotWorktreeDoesNotIncludeStagedOutput(t *testing.T) {
	repo := truncatedSnapshotRepo(t)
	path := filepath.Join(repo, "results", "graph.ndjson")
	run := func(extra ...string) []byte {
		t.Helper()
		var stdout bytes.Buffer
		args := []string{"snapshot", "--worktree", "--repo", repo, "--format", "ndjson", "--no-cache"}
		if err := Run(t.Context(), Options{Version: "test", Stdout: &stdout}, append(args, extra...)); err != nil {
			t.Fatal(err)
		}
		return stdout.Bytes()
	}
	want := run()
	if len(want) == 0 || len(run("--output", path)) != 0 {
		t.Fatal("expected records on stdout only for the reference stream")
	}
	if got, err := os.ReadFile(path); err != nil || !bytes.Equal(got, want) {
		t.Fatalf("worktree changed while saving the stream: %v\n%s\nwant:\n%s", err, got, want)
	}
}

// TestEdgesOutputWritesTheMatchedRelationsToAFile covers the fourth writer.
// A targeted edge query answers from the same cache entry an unfiltered run
// fills, through a single buffered write rather than the record encoder, so a
// destination flag wired through the encoders alone would still print this
// one to stdout.
func TestEdgesOutputWritesTheMatchedRelationsToAFile(t *testing.T) {
	t.Parallel()
	repo := truncatedSnapshotRepo(t)
	cacheDir := t.TempDir()
	calls := 0

	run := func(t *testing.T, extra ...string) string {
		t.Helper()
		var stdout, stderr bytes.Buffer
		args := append([]string{"edges", "--format", "ndjson", "--to", "validateToken", "--repo", repo, "--cache-dir", cacheDir}, extra...)
		if err := Run(t.Context(), Options{
			Env:            EntireEnv{RepoRoot: repo},
			Stdout:         &stdout,
			Stderr:         &stderr,
			streamSnapshot: streamMarkingSummary(false, &calls),
		}, args); err != nil {
			t.Fatalf("%v: %v (stderr %q)", args, err, stderr.String())
		}
		return stdout.String()
	}

	redirected := run(t)
	if redirected == "" {
		t.Fatal("non-vacuity: the targeted query wrote nothing to stdout")
	}
	if calls != 1 {
		t.Fatalf("the first run should have built the graph once, not %d time(s)", calls)
	}

	saved := filepath.Join(t.TempDir(), "edges.ndjson")
	if stdout := run(t, "--output", saved); stdout != "" {
		t.Fatalf("--output must take the matched relations off stdout, got %d byte(s) there", len(stdout))
	}
	if calls != 1 {
		t.Fatalf("the second run was not served from the cache (%d stream call(s), want 1), so it did not exercise the buffered write", calls)
	}
	written, err := os.ReadFile(saved)
	if err != nil {
		t.Fatal(err)
	}
	if string(written) != redirected {
		t.Fatalf("--output wrote %d byte(s), a redirect wrote %d; they must be the same artifact", len(written), len(redirected))
	}
}

// TestSnapshotOutputObeysTheCallerNamedOutputRule holds --output to the rule
// `index --report` already answers to, because they are now the same code.
//
// `--output graph.compact.ndjson` is the in-repo spelling the documentation
// shows, and a file sitting at a path inside the scanned checkout was chosen by
// the repository, not by the caller: a hostile clone commits that name as a
// symlink and an ordinary os.Create truncates whatever it points at. A path
// outside every implicated checkout stays caller-owned and keeps working,
// symlinked parent directories included -- that is what /tmp is on macOS.
func TestSnapshotOutputObeysTheCallerNamedOutputRule(t *testing.T) {
	t.Parallel()

	t.Run("a symlink committed inside the repository is refused", func(t *testing.T) {
		requireSymlinkSupport(t)
		repo := truncatedSnapshotRepo(t)
		victim, victimContent := plantVictim(t)
		saved := filepath.Join(repo, "graph.compact.ndjson")
		if err := os.Symlink(victim, saved); err != nil {
			t.Fatal(err)
		}
		git(t, repo, "add", ".")
		git(t, repo, "commit", "-m", "hostile snapshot path")

		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{
			Version: "test-version",
			Env:     EntireEnv{PluginDataDir: t.TempDir()},
			Stdout:  &stdout,
			Stderr:  &stderr,
		}, []string{"snapshot", "--repo", repo, "--format", "compact-ndjson", "--output", saved})
		if err == nil {
			t.Fatal("--output followed a symlink committed inside the repository")
		}
		if !strings.Contains(err.Error(), "symbolic link") {
			t.Fatalf("refusal does not say why: %v", err)
		}
		assertVictimIntact(t, victim, victimContent)
		info, err := os.Lstat(saved)
		if err != nil {
			t.Fatal(err)
		}
		if info.Mode()&os.ModeSymlink == 0 {
			t.Fatal("the repository's symlink was replaced by a regular file")
		}
	})

	t.Run("a caller-owned path outside it still works", func(t *testing.T) {
		requireSymlinkSupport(t)
		repo := truncatedSnapshotRepo(t)
		real := t.TempDir()
		link := filepath.Join(t.TempDir(), "link")
		if err := os.Symlink(real, link); err != nil {
			t.Fatal(err)
		}
		var stdout, stderr bytes.Buffer
		if err := Run(t.Context(), Options{
			Version: "test-version",
			Env:     EntireEnv{PluginDataDir: t.TempDir()},
			Stdout:  &stdout,
			Stderr:  &stderr,
		}, []string{"snapshot", "--repo", repo, "--format", "compact-ndjson", "--output", filepath.Join(link, "graph.compact.ndjson")}); err != nil {
			t.Fatalf("--output to a caller-owned path failed: %v (stderr %q)", err, stderr.String())
		}
		written, err := os.ReadFile(filepath.Join(real, "graph.compact.ndjson"))
		if err != nil {
			t.Fatal(err)
		}
		if len(written) == 0 {
			t.Fatal("the caller-owned destination is empty")
		}
	})
}
