package cli

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

// repoPathCommands is every command that takes --repo, with the other
// arguments it needs to reach repository resolution. The --repo value, when
// the path comes from the flag, is appended by the caller.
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
		{"unused"},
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
		// A relative cache root is placed at the repository, so a failure
		// of the chosen path must not fall back to the working directory.
		{"cache", "prune", "--dry-run", "--cache-dir", "rel"},
		{"doctor", "--cache-dir", cacheDir},
	}
}

// badRepoPaths are paths that cannot be confirmed to be a directory: a
// missing one, a file, and a symlink loop where the platform can make one.
func badRepoPaths(t *testing.T) map[string]string {
	t.Helper()
	root := t.TempDir()
	file := filepath.Join(root, "afile")
	if err := os.WriteFile(file, []byte("x\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	paths := map[string]string{"missing": filepath.Join(root, "nonexistent", "dir"), "file": file}
	loop := filepath.Join(root, "loop")
	if err := os.Symlink(loop, loop); err == nil {
		paths["loop"] = loop
	} else if runtime.GOOS != "windows" {
		t.Fatalf("create symlink loop: %v", err)
	}
	return paths
}

// TestRepoPathThatNamesNoDirectoryFailsEveryCommand pins that a chosen
// repository path, from --repo or ENTIRE_REPO_ROOT, that cannot be confirmed
// to be a directory fails every command with one message and exit status 1,
// before any Git subprocess or repository discovery could word it
// differently, and that stats and cache prune no longer succeed on it. doctor
// reports everything before it fails, so it is checked by its report. A query
// answered from a pre-delivered payload never resolves the repository;
// TestSearchEchoesPreDeliveredPayload pins that.
func TestRepoPathThatNamesNoDirectoryFailsEveryCommand(t *testing.T) {
	t.Parallel()
	for name, bad := range badRepoPaths(t) {
		for _, source := range []string{"--repo", "ENTIRE_REPO_ROOT"} {
			for _, command := range repoPathCommands(t) {
				args := append([]string{}, command...)
				var env EntireEnv
				if source == "--repo" {
					args = append(args, "--repo", bad)
				} else {
					env.RepoRoot = bad
				}
				t.Run(name+"/"+source+"/"+strings.Join(command[:min(2, len(command))], " "), func(t *testing.T) {
					t.Parallel()
					var out bytes.Buffer
					err := Run(t.Context(), Options{Version: "test", Env: env, Stdout: &out, Stderr: &out}, args)
					want := bad + ": no such directory"
					// On Windows the metadata guard's resolver cannot inspect a symlink
					// loop as a redirect and refuses it, failing closed, before any stat;
					// setup and agent-guide resolve their root without that guard.
					if name == "loop" && runtime.GOOS == "windows" && command[0] != "setup" && command[0] != "agent-guide" {
						const refusal = "refuse Git subprocesses for unsafe or unreadable repository metadata"
						if err == nil || ExitCode(err) != ExitError || command[0] != "doctor" && !strings.Contains(err.Error(), refusal) ||
							command[0] == "doctor" && (!strings.Contains(out.String(), "repo_error="+refusal) ||
								!strings.Contains(out.String(), "problem: "+source+" "+bad+": "+refusal)) {
							t.Fatalf("%v = %v (exit %d)\n%s\nwant the metadata guard's refusal", args, err, ExitCode(err), out.String())
						}
						return
					}
					if command[0] == "doctor" {
						for _, line := range []string{"repo_error=" + want + "\n", "problem: " + source + " " + want + "\n"} {
							if !strings.Contains(out.String(), line) {
								t.Errorf("%v lacks %q:\n%s", args, line, out.String())
							}
						}
					} else if err == nil || err.Error() != want || !errors.Is(err, agentsetup.ErrNoSuchDirectory) {
						t.Fatalf("%v = %v\n%s\nwant error %q", args, err, out.String(), want)
					}
					if ExitCode(err) != ExitError {
						t.Fatalf("%v error %v: exit %d, want %d", args, err, ExitCode(err), ExitError)
					}
				})
			}
		}
	}
}

// TestChosenRepoAsksTheRedirectGuardFirst pins the order in checkChosenRepo:
// a path the metadata guard's resolver refuses as an off-volume redirect gets
// the guard's refusal, not the directory check, which would stat the path and
// follow the redirect. The redirect itself needs a network share to build, so
// the resolver's answer is supplied here.
func TestChosenRepoAsksTheRedirectGuardFirst(t *testing.T) {
	t.Parallel()
	missing := filepath.Join(t.TempDir(), "nonexistent")
	var asked []string
	err := checkChosenRepo(missing, func(path string) bool {
		asked = append(asked, path)
		return true
	})
	if len(asked) != 1 || asked[0] != missing {
		t.Fatalf("redirect guard asked %q, want [%q]", asked, missing)
	}
	if err == nil || errors.Is(err, agentsetup.ErrNoSuchDirectory) || !strings.Contains(err.Error(), "refuse Git subprocesses") {
		t.Fatalf("checkChosenRepo on a refused redirect = %v, want the metadata guard's refusal", err)
	}
	if err := checkChosenRepo(missing, func(string) bool { return false }); !errors.Is(err, agentsetup.ErrNoSuchDirectory) {
		t.Fatalf("checkChosenRepo on a missing path = %v, want ErrNoSuchDirectory", err)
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
