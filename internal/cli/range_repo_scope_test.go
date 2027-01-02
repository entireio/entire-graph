package cli

import (
	"bytes"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

var rangeRepoRootCommands = []string{"diff", "analyze", "commit", "checkpoint", "relation-diff", "risk"}

var nonRangeCommands = []string{
	"doctor", "configure", "cache", "capabilities",
	"snapshot", "snapshot-query", "symbols", "edges", "query", "search", "context", "store", "index", "health", "def",
	"explain", "neighbors", "impact", "file", "path", "entry-points", "unused", "cycles", "check-imports",
	"stats", "statusline", "agent-guide",
	"setup", "hook", "version", "help",
}

func rangeRefusalMessage(command string) string {
	if command == "analyze" {
		command = "diff"
	}
	return command + " requires --repo to name the checkout root; subdirectories are not supported"
}

func assertDirEmpty(t *testing.T, dir string) {
	t.Helper()
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatalf("read cache dir %s: %v", dir, err)
	}
	if len(entries) != 0 {
		names := make([]string, 0, len(entries))
		for _, entry := range entries {
			names = append(names, entry.Name())
		}
		t.Fatalf("cache dir %s is not empty after refusal: %v", dir, names)
	}
}

func assertRangeRefusal(t *testing.T, command string, err error, out *bytes.Buffer, cacheDir string) {
	t.Helper()
	want := rangeRefusalMessage(command)
	if err == nil || err.Error() != want {
		t.Fatalf("%s: error = %v, want exact refusal %q", command, err, want)
	}
	if code := ExitCode(err); code != ExitError {
		t.Fatalf("%s: exit code = %d, want %d", command, code, ExitError)
	}
	if out.Len() != 0 {
		t.Fatalf("%s: stdout = %q, want empty output on refusal", command, out.String())
	}
	assertDirEmpty(t, cacheDir)
}

func rangeCommandArgs(command, repoFlag string) []string {
	var args []string
	switch command {
	case "relation-diff":
		args = []string{command, "--base", "HEAD~1", "--head", "HEAD", "--format", "json"}
	case "risk":
		args = []string{command, "--format", "json"}
	case "checkpoint":
		args = []string{command, "--json", "abcdef123456"}
	default:
		args = []string{command, "--json"}
	}
	if repoFlag != "" {
		args = append(args, "--repo", repoFlag)
	}
	return args
}

// TestRangeCommandListCoversEveryRangeCommand keeps rangeRepoRootCommands and
// nonRangeCommands an exact partition of dispatchCommands, and forces any
// command whose doc declares --base, --checkpoint, or a value-taking --head
// into rangeRepoRootCommands.
func TestRangeCommandListCoversEveryRangeCommand(t *testing.T) {
	rangeSet := map[string]bool{}
	for _, cmd := range rangeRepoRootCommands {
		if rangeSet[cmd] {
			t.Fatalf("duplicate command %q in rangeRepoRootCommands", cmd)
		}
		rangeSet[cmd] = true
	}
	nonRangeSet := map[string]bool{}
	for _, cmd := range nonRangeCommands {
		if nonRangeSet[cmd] {
			t.Fatalf("duplicate command %q in nonRangeCommands", cmd)
		}
		if rangeSet[cmd] {
			t.Fatalf("command %q appears in both rangeRepoRootCommands and nonRangeCommands", cmd)
		}
		nonRangeSet[cmd] = true
	}

	dispatchSet := map[string]bool{}
	for _, cmd := range dispatchCommands {
		dispatchSet[cmd] = true
		if !rangeSet[cmd] && !nonRangeSet[cmd] {
			t.Errorf("dispatched command %q is missing from both rangeRepoRootCommands and nonRangeCommands", cmd)
		}
	}
	for cmd := range rangeSet {
		if !dispatchSet[cmd] {
			t.Errorf("rangeRepoRootCommands entry %q is not in dispatchCommands", cmd)
		}
	}
	for cmd := range nonRangeSet {
		if !dispatchSet[cmd] {
			t.Errorf("nonRangeCommands entry %q is not in dispatchCommands", cmd)
		}
	}

	for _, entry := range commandDocs {
		doc, ok := findCommandDoc(entry.name)
		if !ok {
			t.Fatalf("findCommandDoc(%q) failed", entry.name)
		}
		for _, flag := range doc.flags {
			isRangeFlag := flag.name == "--base" || flag.name == "--checkpoint" || (flag.name == "--head" && flag.arg != "")
			if isRangeFlag && !rangeSet[entry.name] {
				t.Errorf("command %q defines range flag %q (arg %q) but is not in rangeRepoRootCommands", entry.name, flag.name, flag.arg)
			}
		}
	}
}

func newRangeReproRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.email", "test@example.com")
	git(t, repo, "config", "user.name", "Test")
	write(t, repo, "go.mod", "module example.com/repro\n\ngo 1.24\n")
	write(t, repo, "sub/s.go", "package sub\n\nfunc Helper(x int) int { return x }\n\nfunc S(a int) int { return a }\n")
	write(t, repo, "a.go", "package repro\n\nimport \"example.com/repro/sub\"\n\nfunc A() int { return sub.S(1) }\n")
	write(t, repo, "b.go", "package repro\n\nimport \"example.com/repro/sub\"\n\nfunc B() int { return sub.S(2) }\n")
	write(t, repo, "c.go", "package repro\n\nimport \"example.com/repro/sub\"\n\nfunc C() int { return sub.S(3) }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")

	write(t, repo, "sub/s.go", "package sub\n\nfunc Helper(x int) int { return x }\n\nfunc S(a, b int) int { return Helper(a + b) }\n")
	write(t, repo, "a.go", "package repro\n\nimport \"example.com/repro/sub\"\n\nfunc A() int { return sub.S(1, 2) }\n")
	write(t, repo, "b.go", "package repro\n\nimport \"example.com/repro/sub\"\n\nfunc B() int { return sub.S(2, 3) }\n")
	write(t, repo, "c.go", "package repro\n\nimport \"example.com/repro/sub\"\n\nfunc C() int { return sub.S(3, 4) }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "change\n\nEntire-Checkpoint: abcdef123456")
	return repo
}

// TestRangeCommandsRepoSpellings is the single table-driven test for range
// command checkout-root enforcement across explicit --repo, ENTIRE_REPO_ROOT,
// implicit cwd discovery, and checkout layouts (ordinary, linked worktree,
// symlinked root, and submodule).
func TestRangeCommandsRepoSpellings(t *testing.T) {
	repo := newRangeReproRepo(t)
	if err := requireRangeRepoRoot(t.Context(), repo, "diff"); err != nil {
		t.Fatalf("checkout root rejected: %v", err)
	}

	checkLayout := func(t *testing.T, root string) {
		t.Helper()
		sub := filepath.Join(root, "sub")
		for _, command := range rangeRepoRootCommands {
			t.Run(command, func(t *testing.T) {
				cases := []struct {
					name       string
					workdir    string
					repoFlag   string
					envRepo    string
					wantRefuse bool
				}{
					{name: "explicit_root", workdir: root, repoFlag: root},
					{name: "env_root", workdir: root, envRepo: root},
					{name: "explicit_abs_subdir", workdir: root, repoFlag: sub, wantRefuse: true},
					{name: "env_abs_subdir", workdir: root, envRepo: sub, wantRefuse: true},
					{name: "repo_sub_from_root", workdir: root, repoFlag: "sub", wantRefuse: true},
					{name: "repo_dot_from_sub", workdir: sub, repoFlag: ".", wantRefuse: true},
					{name: "implicit_repo_from_sub", workdir: sub},
				}
				for _, tc := range cases {
					t.Run(tc.name, func(t *testing.T) {
						t.Chdir(tc.workdir)
						var out bytes.Buffer
						cacheDir := t.TempDir()
						err := Run(t.Context(), Options{
							Env:    EntireEnv{RepoRoot: tc.envRepo, PluginDataDir: cacheDir},
							Stdout: &out,
							Stderr: io.Discard,
						}, rangeCommandArgs(command, tc.repoFlag))
						if tc.wantRefuse {
							assertRangeRefusal(t, command, err, &out, cacheDir)
							return
						}
						if err != nil {
							t.Fatalf("%s (%s): unexpected error %v (exit %d)", command, tc.name, err, ExitCode(err))
						}
						if !json.Valid(out.Bytes()) || !strings.Contains(out.String(), "sub/s.go") {
							t.Fatalf("%s (%s): output = %q; want valid JSON containing root-relative sub/s.go", command, tc.name, out.String())
						}
					})
				}
			})
		}
	}

	t.Run("ordinary", func(t *testing.T) { checkLayout(t, repo) })
	t.Run("linked_worktree", func(t *testing.T) {
		linked := filepath.Join(t.TempDir(), "linked checkout")
		git(t, repo, "worktree", "add", "--detach", linked, "HEAD")
		checkLayout(t, linked)
	})
	t.Run("symlink", func(t *testing.T) {
		requireSymlinkSupport(t)
		alias := filepath.Join(t.TempDir(), "alias")
		if err := os.Symlink(repo, alias); err != nil {
			t.Fatal(err)
		}
		checkLayout(t, alias)
	})
	t.Run("submodule", func(t *testing.T) {
		parent := t.TempDir()
		git(t, parent, "init")
		git(t, parent, "config", "user.email", "test@example.com")
		git(t, parent, "config", "user.name", "Test")
		write(t, parent, "README.md", "parent\n")
		git(t, parent, "add", ".")
		git(t, parent, "commit", "-m", "parent initial")
		git(t, parent, "-c", "protocol.file.allow=always", "submodule", "add", repo, "child")
		git(t, parent, "commit", "-m", "add submodule")
		checkLayout(t, filepath.Join(parent, "child"))
	})

	t.Run("risk_extra_subdir_spellings", func(t *testing.T) {
		runRiskAt := func(t *testing.T, workdir, repoFlag string) {
			t.Helper()
			t.Chdir(workdir)
			var out bytes.Buffer
			cacheDir := t.TempDir()
			err := Run(t.Context(), Options{
				Env:    EntireEnv{PluginDataDir: cacheDir},
				Stdout: &out,
				Stderr: io.Discard,
			}, rangeCommandArgs("risk", repoFlag))
			assertRangeRefusal(t, "risk", err, &out, cacheDir)
		}
		t.Run("trailing_slash_subdir", func(t *testing.T) {
			runRiskAt(t, repo, "sub/")
		})
		t.Run("symlink_to_subdir", func(t *testing.T) {
			requireSymlinkSupport(t)
			link := filepath.Join(t.TempDir(), "sub-link")
			if err := os.Symlink(filepath.Join(repo, "sub"), link); err != nil {
				t.Fatal(err)
			}
			runRiskAt(t, repo, link)
		})
	})
}

func TestRiskGateSubdirectoryRepoScope(t *testing.T) {
	repo := newRangeReproRepo(t)
	sub := filepath.Join(repo, "sub")

	runGate := func(t *testing.T, workdir, format, repoFlag string) (string, error, string) {
		t.Helper()
		t.Chdir(workdir)
		args := []string{"risk", "--base", "HEAD~1", "--head", "HEAD", "--max-dependents", "2", "--format", format}
		if repoFlag != "" {
			args = append(args, "--repo", repoFlag)
		}
		var out bytes.Buffer
		cacheDir := t.TempDir()
		err := Run(t.Context(), Options{
			Env:    EntireEnv{PluginDataDir: cacheDir},
			Stdout: &out,
			Stderr: io.Discard,
		}, args)
		return out.String(), err, cacheDir
	}

	assertGateFailed := func(t *testing.T, format, out string, err error) {
		t.Helper()
		if code := ExitCode(err); code != ExitThreshold {
			t.Fatalf("%s: exit code = %d (err = %v), want %d", format, code, err, ExitThreshold)
		}
		if format == "text" {
			if !strings.Contains(out, "GATE: FAILED") || strings.Contains(out, "GATE: PASSED") {
				t.Fatalf("text output did not report GATE: FAILED:\n%s", out)
			}
			return
		}
		var report riskReport
		if jsonErr := json.Unmarshal([]byte(out), &report); jsonErr != nil {
			t.Fatalf("invalid JSON report: %v\n%s", jsonErr, out)
		}
		if report.Gate == nil || !report.Gate.Failed {
			t.Fatalf("expected failed gate in report, got %+v", report.Gate)
		}
		idx := slices.IndexFunc(report.Entries, func(e riskEntry) bool { return e.Name == "S" })
		if idx < 0 {
			t.Fatalf("entry S missing from report: %+v", report.Entries)
		}
		if got := report.Entries[idx].Evidence.DirectCallers; got != 3 {
			t.Fatalf("S direct callers = %d, want 3 (entry: %+v)", got, report.Entries[idx])
		}
	}

	for _, format := range []string{"text", "json"} {
		t.Run(format, func(t *testing.T) {
			rootOut, rootErr, _ := runGate(t, repo, format, "")
			assertGateFailed(t, format, rootOut, rootErr)

			subImplicitOut, subImplicitErr, _ := runGate(t, sub, format, "")
			assertGateFailed(t, format, subImplicitOut, subImplicitErr)
			if subImplicitOut != rootOut {
				t.Fatalf("implicit sub/ stdout differed from root stdout\n--- root ---\n%s\n--- sub ---\n%s", rootOut, subImplicitOut)
			}
		})
	}

	// assertRangeRefusal requires empty stdout, so neither refused case can emit GATE: PASSED.
	for _, tc := range []struct {
		name     string
		workdir  string
		repoFlag string
	}{
		{name: "repo_sub_from_root", workdir: repo, repoFlag: "sub"},
		{name: "repo_dot_from_sub", workdir: sub, repoFlag: "."},
	} {
		t.Run(tc.name, func(t *testing.T) {
			out, err, cacheDir := runGate(t, tc.workdir, "text", tc.repoFlag)
			assertRangeRefusal(t, "risk", err, bytes.NewBufferString(out), cacheDir)
		})
	}
}
