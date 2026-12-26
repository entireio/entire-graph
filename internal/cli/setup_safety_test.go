package cli

import (
	"bytes"
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

// realGitRepoForTest is a repository git itself accepts, with one commit, isolated from the
// caller's global and system configuration and global excludes file.
func realGitRepoForTest(t *testing.T, dir string) string {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	gitForTest(t, dir, "init", "-q")
	gitForTest(t, dir, "commit", "-q", "--allow-empty", "-m", "init")
	return dir
}

func gitForTest(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", append([]string{"-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "init.defaultBranch=main", "-c", "core.excludesFile="}, args...)...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL="+os.DevNull)
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, out)
	}
	return string(out)
}

func gitIgnoresForTest(t *testing.T, dir, path string) bool {
	t.Helper()
	cmd := exec.Command("git", "-c", "core.excludesFile=", "check-ignore", "-q", "--no-index", "--", path)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL="+os.DevNull)
	err := cmd.Run()
	var exit *exec.ExitError
	if err != nil && !(errors.As(err, &exit) && exit.ExitCode() == 1) {
		t.Fatalf("git check-ignore: %v", err)
	}
	return err == nil
}

func runSetupWithOptionsForTest(t *testing.T, opts Options, repo string, extra ...string) string {
	t.Helper()
	var out bytes.Buffer
	opts.Stdout, opts.Stderr = &out, &out
	args := append([]string{"setup", "--repo", repo}, extra...)
	if err := Run(context.Background(), opts, args); err != nil {
		t.Fatalf("setup %v: %v\n%s", extra, err, out.String())
	}
	return out.String()
}

// TestSetupSecondRunChangesNoInode is the trail's done-when check: a second setup, with the hook
// and the status line, changes no inode of anything setup writes, the exclude entry included, and
// neither does one after a formatter padded the managed block.
func TestSetupSecondRunChangesNoInode(t *testing.T) {
	t.Parallel()
	repo := realGitRepoForTest(t, t.TempDir())
	home := tempHome(t)
	runSetupForTest(t, home, repo, "--statusline")
	exclude := filepath.Join(repo, ".git", "info", "exclude")
	names := []string{agentsetup.Path, "AGENTS.md", "CLAUDE.md", agentsetup.ClaudeLocalSettings}
	stat := func() map[string]os.FileInfo {
		infos := map[string]os.FileInfo{}
		for _, name := range append(names, exclude) {
			path := name
			if !filepath.IsAbs(path) {
				path = filepath.Join(repo, filepath.FromSlash(name))
			}
			info, err := os.Stat(path)
			if err != nil {
				t.Fatal(err)
			}
			infos[name] = info
		}
		return infos
	}
	compare := func(label string, before map[string]os.FileInfo, out string) {
		t.Helper()
		after := stat()
		for name, info := range before {
			if !os.SameFile(info, after[name]) || !info.ModTime().Equal(after[name].ModTime()) || info.Size() != after[name].Size() {
				t.Errorf("%s: %s was rewritten\n%s", label, name, out)
			}
		}
		if !strings.Contains(out, "already current") {
			t.Errorf("%s: the row must say already current:\n%s", label, out)
		}
	}
	before := stat()
	compare("second run", before, runSetupForTest(t, home, repo, "--statusline"))

	agents := filepath.Join(repo, "AGENTS.md")
	content, err := os.ReadFile(agents)
	if err != nil {
		t.Fatal(err)
	}
	padded := strings.Replace(string(content), "<!-- entire-agent:begin -->\n", "<!-- entire-agent:begin -->\n\n", 1)
	padded = strings.Replace(padded, "\n<!-- entire-agent:end -->", "\n\n<!-- entire-agent:end -->", 1)
	if err := os.WriteFile(agents, []byte(padded), 0o644); err != nil {
		t.Fatal(err)
	}
	before = stat()
	compare("after a formatter padded the block", before, runSetupForTest(t, home, repo, "--statusline"))
}

// TestSetupIgnoresSettingsLocalWhenNothingDoes catches the settings file the help calls untracked
// showing up in git status: setup adds it to info/exclude once, anchored at the repository's own
// path, and leaves the exclude file alone when a rule already ignores it or no settings file exists.
func TestSetupIgnoresSettingsLocalWhenNothingDoes(t *testing.T) {
	t.Parallel()
	t.Run("nothing ignores it", func(t *testing.T) {
		t.Parallel()
		repo := realGitRepoForTest(t, t.TempDir())
		if gitIgnoresForTest(t, repo, agentsetup.ClaudeLocalSettings) {
			t.Fatal("precondition: the fixture already ignores the file")
		}
		out := runSetupForTest(t, tempHome(t), repo)
		if !gitIgnoresForTest(t, repo, agentsetup.ClaudeLocalSettings) {
			t.Fatalf("settings.local.json is not ignored after setup:\n%s", out)
		}
		if !strings.Contains(out, "added /.claude/settings.local.json to ") {
			t.Errorf("the row must name the entry:\n%s", out)
		}
		if status := gitForTest(t, repo, "status", "--porcelain", "--untracked-files=all"); strings.Contains(status, "settings.local.json") {
			t.Errorf("git status still lists it:\n%s", status)
		}
		runSetupForTest(t, tempHome(t), repo)
		exclude, err := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		if err != nil {
			t.Fatal(err)
		}
		if n := strings.Count(string(exclude), "/.claude/settings.local.json\n"); n != 1 {
			t.Errorf("exclude holds the entry %d times:\n%s", n, exclude)
		}
	})
	t.Run("a subdirectory project is anchored at its own path", func(t *testing.T) {
		t.Parallel()
		top := realGitRepoForTest(t, t.TempDir())
		project := filepath.Join(top, "apps", "web [beta]")
		if err := os.MkdirAll(project, 0o755); err != nil {
			t.Fatal(err)
		}
		runSetupForTest(t, tempHome(t), project)
		if !gitIgnoresForTest(t, top, "apps/web [beta]/.claude/settings.local.json") {
			t.Fatal("the subdirectory project's settings file is not ignored")
		}
		if gitIgnoresForTest(t, top, ".claude/settings.local.json") {
			t.Error("the entry was not anchored at the project's path")
		}
	})
	t.Run("control: a .gitignore already ignores it", func(t *testing.T) {
		t.Parallel()
		repo := realGitRepoForTest(t, t.TempDir())
		if err := os.WriteFile(filepath.Join(repo, ".gitignore"), []byte(".claude/settings.local.json\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		before, _ := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		out := runSetupForTest(t, tempHome(t), repo)
		after, _ := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		if !bytes.Equal(before, after) || strings.Contains(out, "git ignore") {
			t.Errorf("exclude changed although .gitignore covers the file:\n%s", out)
		}
	})
	t.Run("a .gitignore that re-includes it is reported", func(t *testing.T) {
		t.Parallel()
		repo := realGitRepoForTest(t, t.TempDir())
		if err := os.WriteFile(filepath.Join(repo, ".gitignore"), []byte("!/.claude/settings.local.json\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		for run := 0; run < 2; run++ {
			out := runSetupForTest(t, tempHome(t), repo)
			if !strings.Contains(out, "! git ignore") || !strings.Contains(out, "re-includes it") || strings.Contains(out, "(nothing ignored it)") {
				t.Fatalf("run %d: a negated file must be a warning, not done:\n%s", run+1, out)
			}
		}
	})
	t.Run("negative: opting out of the hook and the status line leaves git alone", func(t *testing.T) {
		t.Parallel()
		repo := realGitRepoForTest(t, t.TempDir())
		writeLocalSettings(t, repo, `{"permissions":{}}`)
		before, _ := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		out := runSetupForTest(t, tempHome(t), repo, "--no-claude-hook", "--no-statusline")
		after, _ := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		if !bytes.Equal(before, after) || strings.Contains(out, "git ignore") {
			t.Errorf("exclude changed although both settings steps were skipped:\n%s", out)
		}
	})
	t.Run("negative: no settings file is written", func(t *testing.T) {
		t.Parallel()
		repo := realGitRepoForTest(t, t.TempDir())
		before, _ := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		runSetupForTest(t, tempHome(t), repo, "--no-claude-hook", "--no-statusline")
		after, _ := os.ReadFile(filepath.Join(repo, ".git", "info", "exclude"))
		if !bytes.Equal(before, after) {
			t.Error("exclude changed although setup wrote no settings file")
		}
	})
}

// TestSetupInALinkedWorktreeUsesTheMainCheckoutSettings catches a linked worktree that has the
// guides and no hook Claude Code can find: setup there finds the main checkout's hook, which Claude
// Code reads in the worktree, instead of writing a file Claude Code never reads.
func TestSetupInALinkedWorktreeUsesTheMainCheckoutSettings(t *testing.T) {
	t.Parallel()
	if runtime.GOOS == "windows" {
		t.Skip("on Windows Claude Code reads the linked worktree's own settings.local.json")
	}
	base := t.TempDir()
	main := realGitRepoForTest(t, filepath.Join(base, "main"))
	home := tempHome(t)
	runSetupForTest(t, home, main, "--statusline")
	gitForTest(t, main, "add", "AGENTS.md", "CLAUDE.md", ".entire")
	gitForTest(t, main, "commit", "-q", "-m", "guides")
	worktree := filepath.Join(base, "linked")
	gitForTest(t, main, "worktree", "add", "-q", worktree)

	out := runSetupForTest(t, home, worktree, "--statusline")
	if _, err := os.Lstat(filepath.Join(worktree, ".claude", "settings.local.json")); !os.IsNotExist(err) {
		t.Fatalf("setup wrote the linked worktree's own settings file (%v):\n%s", err, out)
	}
	for _, want := range []string{"Claude hook", "already present; the main checkout's file, which Claude Code reads in this linked worktree", "status line"} {
		if !strings.Contains(out, want) {
			t.Errorf("output must say %q:\n%s", want, out)
		}
	}
	if !gitIgnoresForTest(t, worktree, agentsetup.ClaudeLocalSettings) {
		t.Error("the exclude entry does not cover the linked worktree")
	}
}

// TestSetupStatuslineKeepsAWrapperAroundTheLegacyScript catches --statusline replacing a user's
// wrapper because it mentions the legacy script: the wrapper is kept, the bare shim replaced.
func TestSetupStatuslineKeepsAWrapperAroundTheLegacyScript(t *testing.T) {
	t.Parallel()
	const wrapper = `{"statusLine":{"type":"command","command":"bash -c 'my-segment; sh ~/x/entire-graph-statusline.sh'"}}`
	repo := gitRepoForTest(t, false)
	writeLocalSettings(t, repo, wrapper)
	out := runSetupForTest(t, tempHome(t), repo, "--statusline")
	got, err := os.ReadFile(filepath.Join(repo, ".claude", "settings.local.json"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(got), "my-segment; sh ~/x/entire-graph-statusline.sh") || strings.Contains(string(got), `"entire graph statusline"`) {
		t.Fatalf("the wrapper was replaced:\n%s\n%s", got, out)
	}
	if !strings.Contains(out, "kept your status line") {
		t.Errorf("the row must say the line was kept:\n%s", out)
	}
}

// TestSetupNeverTakesTheHomeFolderAsTheRepository catches setup writing the guides and the Claude
// settings into a home folder under git when the host (or the walk) found it: setup refuses and
// names the folder, while an explicit --repo still installs there.
func TestSetupNeverTakesTheHomeFolderAsTheRepository(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	if err := os.Mkdir(filepath.Join(home, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	opts := Options{Stdout: &out, Stderr: &out, homeDir: func() string { return t.TempDir() }, Env: EntireEnv{RepoRoot: home}}
	err := Run(context.Background(), opts, []string{"setup"})
	if err == nil || !strings.Contains(err.Error(), "home folder") || !strings.Contains(err.Error(), "--repo") {
		t.Fatalf("setup = %v, want a refusal naming the home folder\n%s", err, out.String())
	}
	for _, name := range []string{"AGENTS.md", "CLAUDE.md", ".entire", ".claude"} {
		if _, err := os.Lstat(filepath.Join(home, name)); !os.IsNotExist(err) {
			t.Errorf("setup wrote %s into the home folder", name)
		}
	}
	runSetupWithOptionsForTest(t, Options{homeDir: func() string { return t.TempDir() }}, home, "--no-statusline")
	if _, err := os.Stat(filepath.Join(home, "AGENTS.md")); err != nil {
		t.Errorf("control: an explicit --repo must still install: %v", err)
	}
}

// TestSetupSaysWhenItOverwritesGuideEdits catches hand edits to the guide lost without a word.
func TestSetupSaysWhenItOverwritesGuideEdits(t *testing.T) {
	t.Parallel()
	repo := gitRepoForTest(t, false)
	home := tempHome(t)
	runSetupForTest(t, home, repo, "--no-statusline")
	guide := filepath.Join(repo, filepath.FromSlash(agentsetup.Path))
	content, err := os.ReadFile(guide)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(guide, append(content, "\nAlways run make lint.\n"...), 0o644); err != nil {
		t.Fatal(err)
	}
	out := runSetupForTest(t, home, repo, "--no-statusline")
	if !strings.Contains(out, "overwrote edits in "+agentsetup.Path) {
		t.Fatalf("setup overwrote the edit without saying so:\n%s", out)
	}
	out = runSetupForTest(t, home, repo, "--no-statusline")
	if strings.Contains(out, "overwrote edits") {
		t.Errorf("control: a rerun must not report edits:\n%s", out)
	}
	out = runSetupForTest(t, home, repo, "--no-statusline", "--strict")
	if strings.Contains(out, "overwrote edits") {
		t.Errorf("control: a mode switch must not report edits:\n%s", out)
	}
}

// TestSetupReportsAClaudeHookProblem: a problem the hook check finds is a warning row, and none is
// printed when it finds nothing.
func TestSetupReportsAClaudeHookProblem(t *testing.T) {
	t.Parallel()
	repo := gitRepoForTest(t, false)
	out := runSetupWithOptionsForTest(t, Options{homeDir: tempHome(t), claudeHookProbe: func(context.Context, string) string {
		return "no `entire` on PATH"
	}}, repo, "--no-statusline")
	if !strings.Contains(out, "! Claude hook        no `entire` on PATH") {
		t.Fatalf("the problem must be a warning row:\n%s", out)
	}
	out = runSetupWithOptionsForTest(t, Options{homeDir: tempHome(t), claudeHookProbe: func(context.Context, string) string { return "" }}, repo, "--no-statusline")
	if strings.Contains(out, "! Claude hook") {
		t.Errorf("control: no problem, no warning:\n%s", out)
	}
	out = runSetupWithOptionsForTest(t, Options{homeDir: tempHome(t), claudeHookProbe: func(context.Context, string) string {
		t.Error("the hook was checked although --no-claude-hook skipped it")
		return ""
	}}, repo, "--no-statusline", "--no-claude-hook")
	_ = out
}

// TestProbeClaudeHookOnPath catches the hook command reaching nothing, or an older entire-graph,
// without a word: it runs the command found on PATH and compares the directive it prints.
func TestProbeClaudeHookOnPath(t *testing.T) {
	t.Parallel()
	if runtime.GOOS == "windows" {
		t.Skip("the fake entire is a POSIX shell script")
	}
	directive := strings.NewReplacer(`\`, `\\`, `"`, `\"`, "\n", `\n`, "\t", `\t`).Replace(agentsetup.SubagentDirective)
	for _, tc := range []struct {
		name, script, want string
	}{
		{"current build", `printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"` + strings.ReplaceAll(directive, `'`, `'\''`) + `"}}'`, ""},
		{"a binary without the hook", "echo 'unknown command \"hook\"' >&2; exit 1", "printed no directive (unknown command \"hook\")"},
		{"another version's directive", `printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"entire-graph is installed. Use search."}}'`, "another version's directive"},
		{"silent success", "exit 0", "printed no directive"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			dir := gitRepoForTest(t, false)
			entire := filepath.Join(dir, "entire")
			if err := os.WriteFile(entire, []byte("#!/bin/sh\ncat >/dev/null\n"+tc.script+"\n"), 0o755); err != nil {
				t.Fatal(err)
			}
			got := probeClaudeHookOnPath(context.Background(), dir, func(string) (string, error) { return entire, nil })
			if tc.want == "" && got != "" || tc.want != "" && !strings.Contains(got, tc.want) {
				t.Fatalf("probe = %q, want %q", got, tc.want)
			}
		})
	}
	got := probeClaudeHookOnPath(context.Background(), gitRepoForTest(t, false), func(string) (string, error) { return "", exec.ErrNotFound })
	if !strings.Contains(got, "no `entire` on PATH") {
		t.Fatalf("missing entire: %q", got)
	}
}

// TestProbeClaudeHookOnPathSkipsARootOutsideGit catches a false warning: the hook prints nothing
// outside a git work tree by design, so an empty answer there is not a broken plugin.
func TestProbeClaudeHookOnPathSkipsARootOutsideGit(t *testing.T) {
	t.Parallel()
	root := filepath.Join(t.TempDir(), "plain")
	if err := os.Mkdir(root, 0o755); err != nil {
		t.Fatal(err)
	}
	if insideGitWorkTree(root) {
		t.Skip("the temporary directory is inside a git work tree")
	}
	got := probeClaudeHookOnPath(context.Background(), root, func(string) (string, error) {
		t.Error("the probe looked for entire although the hook would print nothing here")
		return "", exec.ErrNotFound
	})
	if got != "" {
		t.Fatalf("probe outside git = %q, want nothing", got)
	}
}

// TestProbeClaudeHookOnPathIsBoundedWhenAGrandchildHoldsThePipes catches setup hanging on the hook
// check: a plugin process that outlives the CLI keeps stdout open, and the check must still return
// shortly after its deadline.
func TestProbeClaudeHookOnPathIsBoundedWhenAGrandchildHoldsThePipes(t *testing.T) {
	t.Parallel()
	if runtime.GOOS == "windows" {
		t.Skip("the fake entire is a POSIX shell script")
	}
	dir := gitRepoForTest(t, false)
	entire := filepath.Join(dir, "entire")
	if err := os.WriteFile(entire, []byte("#!/bin/sh\n(sleep 30) &\nsleep 30\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 500*time.Millisecond)
	defer cancel()
	start := time.Now()
	got := probeClaudeHookOnPath(ctx, dir, func(string) (string, error) { return entire, nil })
	if elapsed := time.Since(start); elapsed > 10*time.Second {
		t.Fatalf("the check took %v; a held pipe must not outlast WaitDelay", elapsed)
	}
	if !strings.Contains(got, "printed no directive") {
		t.Fatalf("probe = %q, want the no-directive warning", got)
	}
}

// TestSetupLeavesReadOnlyUnchangedFilesAlone catches "openat: permission denied" on a rerun whose
// files are all current but read-only: no write may be attempted on any file setup manages.
func TestSetupLeavesReadOnlyUnchangedFilesAlone(t *testing.T) {
	t.Parallel()
	repo := realGitRepoForTest(t, t.TempDir())
	home := tempHome(t)
	runSetupForTest(t, home, repo, "--statusline")
	paths := []string{
		filepath.Join(repo, filepath.FromSlash(agentsetup.Path)),
		filepath.Join(repo, "AGENTS.md"),
		filepath.Join(repo, "CLAUDE.md"),
		filepath.Join(repo, filepath.FromSlash(agentsetup.ClaudeLocalSettings)),
		filepath.Join(repo, ".git", "info", "exclude"),
	}
	before := map[string]os.FileInfo{}
	for _, path := range paths {
		if err := os.Chmod(path, 0o444); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.Chmod(path, 0o644) })
		info, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		before[path] = info
	}
	out := runSetupForTest(t, home, repo, "--statusline")
	if !strings.Contains(out, "already current") || strings.Contains(out, "! ") {
		t.Errorf("a current, read-only repository must settle quietly:\n%s", out)
	}
	for path, info := range before {
		now, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		if !os.SameFile(info, now) || !info.ModTime().Equal(now.ModTime()) {
			t.Errorf("%s was rewritten", path)
		}
	}
}
