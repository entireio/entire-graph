package cli

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

// repoPathCommands is every command that takes --repo, with the other
// arguments it needs to reach repository resolution. The --repo value is
// appended by the caller.
func repoPathCommands(t *testing.T) [][]string {
	t.Helper()
	scratch := t.TempDir()
	input := filepath.Join(scratch, "build.log")
	if err := os.WriteFile(input, []byte("a.go:2: undefined: A\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	cacheDir := filepath.Join(scratch, "cache")
	return [][]string{
		{"query", "--query", "anything"},
		{"search", "--query", "anything"},
		{"index"},
		{"health"},
		{"def", "A"},
		{"neighbors", "--symbol", "A"},
		{"impact", "--symbol", "A"},
		{"file", "a.go"},
		{"path", "--from", "A", "--to", "B"},
		{"entry-points"},
		{"cycles"},
		{"check-imports", "--from", "a", "--forbid-import", "b"},
		{"relation-diff"},
		{"explain", "--input-file", input, "--no-echo"},
		{"context", "--task", "anything"},
		{"store"},
		{"snapshot"},
		{"symbols"},
		{"edges"},
		{"diff", "--base", "HEAD", "--head", "HEAD"},
		{"analyze", "--base", "HEAD", "--head", "HEAD"},
		{"commit", "HEAD"},
		{"checkpoint", "abc"},
		{"risk", "--base", "HEAD", "--head", "HEAD"},
		{"stats"},
		{"stats", "--transcript", input},
		{"stats", "--sessions-dir", scratch},
		{"agent-guide"},
		{"setup", "--dry-run"},
		{"setup", "install", "codex", "--dry-run"},
		{"setup", "uninstall", "codex", "--dry-run"},
		{"cache", "prune", "--dry-run", "--cache-dir", cacheDir},
	}
}

// TestRepoPathThatNamesNoDirectoryFailsEveryCommand pins that a --repo which
// does not exist, or names a file, fails every command with one message and
// exit status 1, before any Git subprocess or repository discovery could word
// it differently, and that stats and cache prune no longer succeed on it. A
// query answered from a pre-delivered payload never resolves the repository;
// TestSearchEchoesPreDeliveredPayload pins that.
func TestRepoPathThatNamesNoDirectoryFailsEveryCommand(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	file := filepath.Join(root, "afile")
	if err := os.WriteFile(file, []byte("x\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	for _, bad := range []struct{ name, path string }{
		{"missing", filepath.Join(root, "nonexistent", "dir")},
		{"file", file},
	} {
		for _, command := range repoPathCommands(t) {
			args := append(append([]string{}, command...), "--repo", bad.path)
			t.Run(bad.name+"/"+strings.Join(command[:min(2, len(command))], " "), func(t *testing.T) {
				t.Parallel()
				var out bytes.Buffer
				err := Run(t.Context(), Options{Version: "test", Stdout: &out, Stderr: &out}, args)
				want := bad.path + ": no such directory"
				if err == nil || err.Error() != want {
					t.Fatalf("%v = %v\n%s\nwant error %q", args, err, out.String(), want)
				}
				if !errors.Is(err, agentsetup.ErrNoSuchDirectory) || ExitCode(err) != ExitError {
					t.Fatalf("%v error %v: errors.Is ErrNoSuchDirectory=%t, exit %d, want true and %d",
						args, err, errors.Is(err, agentsetup.ErrNoSuchDirectory), ExitCode(err), ExitError)
				}
			})
		}
	}
}

// TestRepoPathFromEnvironmentThatNamesNoDirectoryFails applies the same rule to
// ENTIRE_REPO_ROOT, which resolveRepo takes when --repo is absent.
func TestRepoPathFromEnvironmentThatNamesNoDirectoryFails(t *testing.T) {
	t.Parallel()
	missing := filepath.Join(t.TempDir(), "nonexistent")
	for _, args := range [][]string{
		{"symbols"},
		{"stats"},
		{"cache", "prune", "--dry-run", "--cache-dir", t.TempDir()},
		{"agent-guide"},
		{"setup", "--dry-run"},
	} {
		var out bytes.Buffer
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: missing}, Stdout: &out, Stderr: &out}, args)
		if want := missing + ": no such directory"; err == nil || err.Error() != want {
			t.Fatalf("ENTIRE_REPO_ROOT=%s %v = %v, want %q", missing, args, err, want)
		}
	}
}

// TestDoctorReportsRepoPathThatNamesNoDirectory keeps doctor's contract of
// reporting everything before it fails: the bad path is the repo_error and a
// problem naming where it came from, and the command exits non-zero.
func TestDoctorReportsRepoPathThatNamesNoDirectory(t *testing.T) {
	t.Parallel()
	missing := filepath.Join(t.TempDir(), "nonexistent")
	for _, tc := range []struct {
		source string
		env    EntireEnv
		args   []string
	}{
		{"--repo", EntireEnv{}, []string{"--repo", missing}},
		{"ENTIRE_REPO_ROOT", EntireEnv{RepoRoot: missing}, nil},
	} {
		var out bytes.Buffer
		err := Run(t.Context(), Options{Version: "test", Env: tc.env, Stdout: &out, Stderr: &out},
			append([]string{"doctor", "--cache-dir", t.TempDir()}, tc.args...))
		if err == nil {
			t.Fatalf("doctor with %s %s succeeded:\n%s", tc.source, missing, out.String())
		}
		for _, want := range []string{
			"repo_error=" + missing + ": no such directory\n",
			"problem: " + tc.source + " " + missing + ": no such directory\n",
		} {
			if !strings.Contains(out.String(), want) {
				t.Errorf("doctor with %s lacks %q:\n%s", tc.source, want, out.String())
			}
		}
	}
}

// TestRepoPathMayBeAPlainDirectory pins the other half of the rule: the path
// has to be a directory, not a Git checkout, so the commands that read a plain
// directory keep doing so.
func TestRepoPathMayBeAPlainDirectory(t *testing.T) {
	t.Parallel()
	plain := t.TempDir()
	write(t, plain, "a.go", "package p\n\nfunc A() { B() }\n\nfunc B() {}\n")
	for _, command := range [][]string{
		{"symbols"},
		{"query", "--query", "A"},
		{"def", "A"},
		{"neighbors", "--symbol", "A"},
		{"file", "a.go"},
		{"cycles"},
	} {
		args := append(append([]string{}, command...), "--repo", plain, "--cache-dir", t.TempDir())
		var out bytes.Buffer
		if err := Run(t.Context(), Options{Version: "test", Stdout: &out, Stderr: &out}, args); err != nil {
			t.Errorf("%v on a plain directory = %v\n%s", command, err, out.String())
		}
	}
}

// TestStatsTranscriptNeedsNoRepository pins that the directory rule applies
// only to a chosen path: stats --transcript with no --repo still reports
// outside any repository.
func TestStatsTranscriptNeedsNoRepository(t *testing.T) {
	outside := t.TempDir()
	t.Setenv("GIT_CEILING_DIRECTORIES", filepath.Dir(outside))
	t.Chdir(outside)
	transcript := filepath.Join(outside, "session.jsonl")
	if err := os.WriteFile(transcript, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	if err := Run(t.Context(), Options{Version: "test", Stdout: &out, Stderr: &out},
		[]string{"stats", "--transcript", transcript, "--format", "json"}); err != nil {
		t.Fatalf("stats --transcript outside a repository = %v\n%s", err, out.String())
	}
}
