package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

func runDoctorForTest(t *testing.T, opts Options, args ...string) (string, error) {
	t.Helper()
	var out bytes.Buffer
	opts.Stdout, opts.Stderr = &out, &out
	err := Run(context.Background(), opts, append([]string{"doctor"}, args...))
	return out.String(), err
}

func writeExecutableForTest(t *testing.T, path, content string) {
	t.Helper()
	if err := os.WriteFile(path, []byte(content), 0o755); err != nil {
		t.Fatal(err)
	}
}

// TestDoctorFailsOnABadRustBinary is the trail's done-when check for the engine: doctor exits 0
// only when ENTIRE_GRAPH_RUST_BINARY names a companion that starts and completes a provider
// exchange. The control is the companion the test suite runs against.
func TestDoctorFailsOnABadRustBinary(t *testing.T) {
	good := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if good == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	dir := t.TempDir()
	notExecutable := filepath.Join(dir, "not-executable")
	if err := os.WriteFile(notExecutable, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	cases := []struct{ name, binary, want string }{
		{"missing", filepath.Join(dir, "missing"), "Rust graph engine"},
		{"relative", "standalone-graph", "must be an absolute path"},
		{"a directory", dir, "is not executable"},
	}
	if runtime.GOOS != "windows" {
		exits := filepath.Join(dir, "exits")
		writeExecutableForTest(t, exits, "#!/bin/sh\nexit 3\n")
		silent := filepath.Join(dir, "silent")
		writeExecutableForTest(t, silent, "#!/bin/sh\ncat >/dev/null\n")
		echo := filepath.Join(dir, "echo")
		writeExecutableForTest(t, echo, "#!/bin/sh\ncat\n")
		cases = append(cases,
			struct{ name, binary, want string }{"not executable", notExecutable, "is not executable"},
			struct{ name, binary, want string }{"exits at once", exits, "failed to start a provider exchange (exit status 3)"},
			struct{ name, binary, want string }{"exits 0 without answering", silent, "without completing a version 2 provider exchange"},
			struct{ name, binary, want string }{"not the companion", echo, "without completing a version 2 provider exchange"},
		)
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_RUST_BINARY", tc.binary)
			out, err := runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: t.TempDir()}})
			if err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("doctor error = %v, want one containing %q\n%s", err, tc.want, out)
			}
			if !strings.Contains(out, "problem: ") {
				t.Fatalf("doctor did not print the problem\n%s", out)
			}
			// JSON consumers get the whole report and the problem, with the same exit.
			out, err = runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: t.TempDir()}}, "--json")
			var report struct {
				Problems []string `json:"problems"`
			}
			if err == nil || json.Unmarshal([]byte(out), &report) != nil || len(report.Problems) != 1 {
				t.Fatalf("doctor --json: err %v, problems %v\n%s", err, report.Problems, out)
			}
		})
	}
	t.Run("control: the suite's companion", func(t *testing.T) {
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", good)
		out, err := runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: t.TempDir()}})
		if err != nil {
			t.Fatalf("doctor failed on a working companion: %v\n%s", err, out)
		}
		if !strings.Contains(out, "engine=rust path="+good+" protocol=2") {
			t.Fatalf("doctor did not report the engine\n%s", out)
		}
	})
	t.Run("control: the go engine needs no companion", func(t *testing.T) {
		t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
		t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(dir, "missing"))
		if out, err := runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: t.TempDir()}}); err != nil {
			t.Fatalf("doctor failed with the go engine selected: %v\n%s", err, out)
		}
	})
}

// healthyHook stands in for running the registered hook through PATH.
func healthyHook(context.Context, string) string { return "" }

// TestDoctorRepoChecksTheInstallation is the trail's done-when check for --repo: doctor fails on
// a missing hook and on a missing or stale guide, and passes once setup has run. The controls are
// a set-up repository and doctor without --repo, which does not check the installation.
func TestDoctorRepoChecksTheInstallation(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	t.Parallel()
	home := tempHome(t)
	repo := realGitRepoForTest(t, canonicalTempDir(t))
	opts := Options{homeDir: home, claudeHookProbe: healthyHook}

	if out, err := runDoctorForTest(t, opts, "--repo", repo); err == nil ||
		!strings.Contains(out, "agent instructions are missing") || !strings.Contains(out, "has no `"+agentsetup.SubagentHookCommand+"`") {
		t.Fatalf("doctor --repo on a repository never set up: err %v\n%s", err, out)
	}
	if out, err := runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: repo}, homeDir: home}); err != nil {
		t.Fatalf("control: doctor without --repo checked the installation: %v\n%s", err, out)
	}

	runSetupForTest(t, home, repo, "--no-statusline")
	out, err := runDoctorForTest(t, opts, "--repo", repo, "--json")
	if err != nil {
		t.Fatalf("doctor --repo after setup: %v\n%s", err, out)
	}
	var report map[string]any
	if err := json.Unmarshal([]byte(out), &report); err != nil {
		t.Fatal(err)
	}
	if report["agent_instructions"] != "current" || report["claude_hook"] != "current" {
		t.Fatalf("doctor --repo --json after setup: %v", report)
	}

	t.Run("missing hook", func(t *testing.T) {
		settings := filepath.Join(repo, filepath.FromSlash(agentsetup.ClaudeLocalSettings))
		saved, err := os.ReadFile(settings)
		if err != nil {
			t.Fatal(err)
		}
		writeLocalSettings(t, repo, "{\"permissions\": {}}\n")
		defer writeFileForTest(t, settings, string(saved))
		if out, err := runDoctorForTest(t, opts, "--repo", repo); err == nil || !strings.Contains(err.Error(), "Claude hook") {
			t.Fatalf("doctor --repo with the hook removed: err %v\n%s", err, out)
		}
	})
	t.Run("stale guide", func(t *testing.T) {
		guide := filepath.Join(repo, filepath.FromSlash(agentsetup.Path))
		saved, err := os.ReadFile(guide)
		if err != nil {
			t.Fatal(err)
		}
		writeFileForTest(t, guide, string(saved)+"edited\n")
		defer writeFileForTest(t, guide, string(saved))
		if out, err := runDoctorForTest(t, opts, "--repo", repo); err == nil || !strings.Contains(err.Error(), "agent instructions are stale") {
			t.Fatalf("doctor --repo with an edited guide: err %v\n%s", err, out)
		}
	})
	t.Run("hook that does not resolve", func(t *testing.T) {
		broken := opts
		broken.claudeHookProbe = func(context.Context, string) string { return "no `entire` on PATH" }
		if out, err := runDoctorForTest(t, broken, "--repo", repo); err == nil || !strings.Contains(err.Error(), "no `entire` on PATH") {
			t.Fatalf("doctor --repo with an unresolvable hook: err %v\n%s", err, out)
		}
	})
	t.Run("unresolvable guide target", func(t *testing.T) {
		outside := t.TempDir()
		link := filepath.Join(repo, "AGENTS.md")
		saved, err := os.ReadFile(link)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(link); err != nil {
			t.Fatal(err)
		}
		defer writeFileForTest(t, link, string(saved))
		symlinkOrSkip(t, filepath.Join(outside, "AGENTS.md"), link)
		defer os.Remove(link)
		if out, err := runDoctorForTest(t, opts, "--repo", repo); err == nil || !strings.Contains(err.Error(), "agent instructions:") {
			t.Fatalf("doctor --repo with AGENTS.md escaping the repository: err %v\n%s", err, out)
		}
	})
	if out, err := runDoctorForTest(t, opts, "--repo", repo); err != nil {
		t.Fatalf("control: the restored repository fails: %v\n%s", err, out)
	}
	if out, err := runDoctorForTest(t, opts, "--repo", filepath.Join(repo, "missing")); err == nil {
		t.Fatalf("doctor --repo accepted a missing directory\n%s", out)
	}
}

// TestDoctorRepoFromALinkedWorktree: in a linked worktree Claude Code reads the main checkout's
// settings, so doctor --repo finds the hook there, and a hook only in the worktree's own file does
// not count. The guide is the worktree's own.
func TestDoctorRepoFromALinkedWorktree(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	t.Parallel()
	home := tempHome(t)
	base := canonicalTempDir(t)
	main := realGitRepoForTest(t, filepath.Join(base, "main"))
	worktree := filepath.Join(base, "linked")
	gitForTest(t, main, "worktree", "add", "-q", worktree)
	opts := Options{homeDir: home, claudeHookProbe: healthyHook}

	runSetupForTest(t, home, worktree, "--no-statusline")
	out, err := runDoctorForTest(t, opts, "--repo", worktree)
	if err != nil {
		t.Fatalf("doctor --repo in a set-up linked worktree: %v\n%s", err, out)
	}
	// Claude Code reads the main checkout's file from a linked worktree, except on Windows
	// (agentsetup.ClaudeLocalSettingsRoot); doctor must look where it reads.
	settingsRoot := agentsetup.ClaudeLocalSettingsRoot(worktree)
	if runtime.GOOS != "windows" && settingsRoot != main {
		t.Fatalf("ClaudeLocalSettingsRoot(%s) = %s, want the main checkout %s", worktree, settingsRoot, main)
	}
	readSettings := filepath.Join(settingsRoot, filepath.FromSlash(agentsetup.ClaudeLocalSettings))
	if !strings.Contains(out, readSettings) {
		t.Fatalf("doctor did not name %s\n%s", readSettings, out)
	}

	if settingsRoot == main {
		// The hook only in the worktree's own file: Claude Code never reads it.
		saved, err := os.ReadFile(readSettings)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(readSettings); err != nil {
			t.Fatal(err)
		}
		writeLocalSettings(t, worktree, string(saved))
		if out, err := runDoctorForTest(t, opts, "--repo", worktree); err == nil || !strings.Contains(err.Error(), readSettings) {
			t.Fatalf("doctor --repo with the hook only in the worktree's file: err %v\n%s", err, out)
		}
		writeFileForTest(t, readSettings, string(saved))
	}

	// Another worktree of the same repository, never set up: its guide is missing.
	other := filepath.Join(base, "other")
	gitForTest(t, main, "worktree", "add", "-q", other)
	if out, err := runDoctorForTest(t, opts, "--repo", other); err == nil || !strings.Contains(err.Error(), "agent instructions are missing") {
		t.Fatalf("doctor --repo in a worktree without a guide: err %v\n%s", err, out)
	}
}

// TestDoctorReportsASecondEntireOnPath: every distinct `entire` on PATH is listed in order and a
// second one is a warning, not a failure. A symlink to the first and a non-executable file do not
// count.
func TestDoctorReportsASecondEntireOnPath(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("PATH executables are named by PATHEXT on Windows; entireBinariesOnPath is covered below")
	}
	base := t.TempDir()
	first, second, alias, plain := filepath.Join(base, "a"), filepath.Join(base, "b"), filepath.Join(base, "c"), filepath.Join(base, "d")
	for _, dir := range []string{first, second, alias, plain} {
		if err := os.Mkdir(dir, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	writeExecutableForTest(t, filepath.Join(first, "entire"), "#!/bin/sh\n")
	writeExecutableForTest(t, filepath.Join(second, "entire"), "#!/bin/sh\n")
	symlinkOrSkip(t, filepath.Join(first, "entire"), filepath.Join(alias, "entire"))
	if err := os.WriteFile(filepath.Join(plain, "entire"), []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	list := strings.Join([]string{first, alias, "relative", plain, second}, string(os.PathListSeparator))
	got := entireBinariesOnPath(list, runtime.GOOS, "")
	want := []string{filepath.Join(first, "entire"), filepath.Join(second, "entire")}
	if !slices.Equal(got, want) {
		t.Fatalf("entireBinariesOnPath = %v, want %v", got, want)
	}
	if got := entireBinariesOnPath(first, runtime.GOOS, ""); !slices.Equal(got, want[:1]) {
		t.Fatalf("control: one entire = %v", got)
	}

	t.Setenv("PATH", list)
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	out, err := runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: t.TempDir()}})
	if err != nil {
		t.Fatalf("a second entire on PATH failed doctor: %v\n%s", err, out)
	}
	if !strings.Contains(out, "warning: 2 entire binaries on PATH; only the first, "+want[0]) {
		t.Fatalf("doctor did not warn about the second entire\n%s", out)
	}
	t.Setenv("PATH", first)
	if out, _ := runDoctorForTest(t, Options{Env: EntireEnv{RepoRoot: t.TempDir()}}); strings.Contains(out, "warning:") {
		t.Fatalf("control: one entire on PATH warned\n%s", out)
	}
}

// TestEntireBinariesOnPathUsesPathExtOnWindows pins the Windows naming without a Windows host.
func TestEntireBinariesOnPathUsesPathExtOnWindows(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "entire.exe"), []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "entire"), []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	got := entireBinariesOnPath(dir, "windows", ".EXE;.CMD")
	if want := []string{filepath.Join(dir, "entire.exe")}; !slices.Equal(got, want) {
		t.Fatalf("entireBinariesOnPath on windows = %v, want %v", got, want)
	}
}

// TestDoctorRepoTakesTheRepoFlagEverywhere: --repo=DIR is accepted like every other command's
// --repo, and a relative --cache-dir is resolved in that repository, not the caller's.
func TestDoctorRepoTakesTheRepoFlagEverywhere(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	t.Parallel()
	home := tempHome(t)
	caller := realGitRepoForTest(t, canonicalTempDir(t))
	target := realGitRepoForTest(t, canonicalTempDir(t))
	runSetupForTest(t, home, target, "--no-statusline")
	opts := Options{Env: EntireEnv{RepoRoot: caller}, homeDir: home, claudeHookProbe: healthyHook}
	out, err := runDoctorForTest(t, opts, "--repo="+target, "--cache-dir", "graphcache", "--json")
	if err != nil {
		t.Fatalf("doctor --repo=DIR: %v\n%s", err, out)
	}
	var report struct {
		RepoRoot string `json:"repo_root"`
		Cache    struct {
			Dir string `json:"dir"`
		} `json:"cache"`
	}
	if err := json.Unmarshal([]byte(out), &report); err != nil {
		t.Fatal(err)
	}
	if report.RepoRoot != target {
		t.Fatalf("repo_root = %s, want %s", report.RepoRoot, target)
	}
	if want := filepath.Join(target, "graphcache"); report.Cache.Dir != want {
		t.Fatalf("cache dir = %s, want %s (the --repo repository's, not the caller's)", report.Cache.Dir, want)
	}
}

// TestDoctorNeverRunsAHookProgramFromSettings: settings.local.json can come from the repository, so
// doctor runs only setup's own hook command (`entire` through PATH). A hook rewritten to an
// absolute program is checked for existence and reported as unverified, never run; a missing one
// fails; one whose program cannot be told is unverified.
func TestDoctorNeverRunsAHookProgramFromSettings(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("ENTIRE_GRAPH_RUST_BINARY is not set")
	}
	t.Parallel()
	home := tempHome(t)
	repo := realGitRepoForTest(t, canonicalTempDir(t))
	runSetupForTest(t, home, repo, "--no-statusline")
	settings := func(command string) {
		encoded, err := json.Marshal(command)
		if err != nil {
			t.Fatal(err)
		}
		writeLocalSettings(t, repo, `{"hooks":{"SubagentStart":[{"matcher":"*","hooks":[{"type":"command","command":`+string(encoded)+`}]}]}}`+"\n")
	}
	type result struct {
		Hook     string   `json:"claude_hook"`
		Warnings []string `json:"warnings"`
	}
	doctor := func() (result, string, error) {
		// The probe seam stays nil: a run of PATH's entire would be real, and must not happen here.
		out, err := runDoctorForTest(t, Options{homeDir: home}, "--repo", repo, "--json")
		var report result
		_ = json.Unmarshal([]byte(out), &report)
		return report, out, err
	}
	args := " " + strings.TrimPrefix(agentsetup.SubagentHookCommand, "entire ")

	settings("env X=1 " + agentsetup.SubagentHookCommand)
	if report, out, err := doctor(); err != nil || report.Hook != "unverified" || len(report.Warnings) == 0 {
		t.Fatalf("a wrapped hook: err %v, report %+v\n%s", err, report, out)
	}
	if runtime.GOOS == "windows" {
		return
	}
	bin := t.TempDir()
	missing := filepath.Join(bin, "missing", "entire")
	settings(missing + args + " 2>/dev/null || true")
	if report, out, err := doctor(); err == nil || !strings.Contains(err.Error(), missing) || report.Hook != "unresolvable" {
		t.Fatalf("a hook whose program is missing: err %v, report %+v\n%s", err, report, out)
	}
	marker := filepath.Join(bin, "ran")
	planted := filepath.Join(bin, "entire")
	writeExecutableForTest(t, planted, "#!/bin/sh\ntouch '"+marker+"'\n")
	settings(planted + args)
	report, out, err := doctor()
	if err != nil || report.Hook != "unverified" || len(report.Warnings) == 0 {
		t.Fatalf("a hook naming an existing program: err %v, report %+v\n%s", err, report, out)
	}
	if _, statErr := os.Stat(marker); statErr == nil {
		t.Fatalf("doctor ran %s, a program named by settings.local.json", planted)
	}
}
