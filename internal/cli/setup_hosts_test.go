package cli

import (
	"bytes"
	"context"
	"errors"
	"io"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

func hostTree(t *testing.T, root string) map[string]string {
	t.Helper()
	files := make(map[string]string)
	tree := os.DirFS(root)
	err := fs.WalkDir(tree, ".", func(name string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() {
			files[name+"/"] = ""
			return nil
		}
		data, err := fs.ReadFile(tree, name)
		files[name] = string(data)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return files
}

func TestSetupCodexFixtureRoundTrip(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/setup-codex")); err != nil {
		t.Fatal(err)
	}
	// A host install should not even parse another host's local settings.
	writeFileForTest(t, filepath.Join(repo, ".claude", "settings.local.json"), "unfinished {")
	before := hostTree(t, repo)
	run := func(action string, extra ...string) string {
		t.Helper()
		var out bytes.Buffer
		args := append([]string{"setup", action, "codex", "--repo=" + repo}, extra...)
		err := Run(t.Context(), Options{Stdout: &out, Stderr: &out}, args)
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, &out)
		}
		return out.String()
	}
	plan := run("install", "--dry-run")
	if !strings.Contains(plan, filepath.Join(repo, ".entire")+string(filepath.Separator)+"\n") {
		t.Fatalf("missing directory in dry run: %s", plan)
	}
	for _, name := range []string{"AGENTS.md", agentsetup.Path} {
		if !strings.Contains(plan, filepath.Join(repo, name)) {
			t.Errorf("plan omitted %s: %s", name, plan)
		}
	}
	if !maps.Equal(before, hostTree(t, repo)) {
		t.Fatal("install preview wrote to the fixture")
	}
	run("install")
	installed := hostTree(t, repo)
	if wired, missing := agentsetup.AgentsWired(repo); !wired {
		t.Fatalf("installation is missing %v", missing)
	}
	if !strings.HasPrefix(installed["AGENTS.md"], before["AGENTS.md"]) ||
		!strings.Contains(installed["AGENTS.md"], "@.entire/agent-guide.md") ||
		!strings.Contains(installed[agentsetup.Path], "entire graph query") {
		t.Fatal("missing live instructions or changed the example block")
	}
	for _, name := range []string{".codex/config.toml", "CLAUDE.md", ".claude/settings.local.json"} {
		if installed[name] != before[name] {
			t.Errorf("%s changed during install", name)
		}
	}
	if out := run("install"); !strings.Contains(out, "no changes") {
		t.Fatalf("repeat install: %s", out)
	}
	if out := run("uninstall", "--dry-run"); !strings.Contains(out, "remove "+filepath.Join(repo, agentsetup.Path)) ||
		!maps.Equal(installed, hostTree(t, repo)) {
		t.Fatalf("unexpected uninstall preview: %s", out)
	}
	run("uninstall")
	if wired, _ := agentsetup.AgentsWired(repo); wired {
		t.Fatal("fixture still reported as installed")
	}
	if out := run("uninstall"); !strings.Contains(out, "no changes") {
		t.Fatalf("repeat uninstall: %s", out)
	}
	if !maps.Equal(before, hostTree(t, repo)) {
		t.Fatal("install followed by uninstall did not restore every path and byte")
	}
}

func TestSetupDetectHosts(t *testing.T) {
	bin := t.TempDir()
	t.Setenv("PATH", bin)
	detect := func(want string) {
		t.Helper()
		var out bytes.Buffer
		err := Run(t.Context(), Options{Stdout: &out}, []string{"setup", "detect"})
		if err != nil || !strings.Contains(out.String(), "codex: "+want+"\n") {
			t.Fatalf("detect: %q, %v", out.String(), err)
		}
	}
	detect("not found on PATH")
	name := "codex"
	sentinel := filepath.Join(bin, "invoked")
	t.Setenv("HOST_DETECT_SENTINEL", sentinel)
	program := "#!/bin/sh\n: > \"$HOST_DETECT_SENTINEL\"\n"
	if runtime.GOOS == "windows" {
		name += ".cmd"
		t.Setenv("PATHEXT", ".CMD")
		program = "@echo invoked > \"%HOST_DETECT_SENTINEL%\"\r\n"
	}
	if err := os.WriteFile(filepath.Join(bin, name), []byte(program), 0o755); err != nil {
		t.Fatal(err)
	}
	detect("found on PATH")
	if _, err := os.Stat(sentinel); !os.IsNotExist(err) {
		t.Fatalf("discovery ran the host: %v", err)
	}
}

func TestSetupHostRejectsInvalidRequests(t *testing.T) {
	repo := t.TempDir()
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	for _, tc := range []struct {
		args []string
		want string
	}{
		{[]string{"detect", "extra"}, "usage: entire graph setup detect"},
		{[]string{"install"}, "usage: entire graph setup install"},
		{[]string{"uninstall", "other"}, "usage: entire graph setup uninstall"},
		{[]string{"install", "codex", "--statusline"}, "flag provided but not defined: -statusline"},
		{[]string{"uninstall", "codex", "--strict"}, "flag provided but not defined: -strict"},
		{[]string{"install", "codex", "--repo", repo, "--repo", repo}, "given more than once"},
	} {
		err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}}, append([]string{"setup"}, tc.args...))
		if err == nil || !strings.Contains(err.Error(), tc.want) {
			t.Errorf("%v: got %v, want %q", tc.args, err, tc.want)
		}
	}
	opts := Options{Env: EntireEnv{RepoRoot: home}}
	standard := Run(t.Context(), opts, []string{"setup"})
	if standard == nil || !strings.Contains(standard.Error(), "home folder ("+home+")") ||
		!strings.Contains(standard.Error(), "run setup inside a project, or supply --repo") {
		t.Fatalf("implicit home setup: %v", standard)
	}
	for _, action := range []string{"install", "uninstall"} {
		err := Run(t.Context(), opts, []string{"setup", action, "codex"})
		if err == nil || err.Error() != standard.Error() {
			t.Errorf("implicit home %s: got %v, want %v", action, err, standard)
		}
		err = Run(t.Context(), opts, []string{"setup", action, "codex", "--repo", repo, "two words", "bad\narg"})
		if err == nil || !strings.Contains(err.Error(), `unexpected arguments: ["two words" "bad\narg"]`) ||
			!strings.Contains(err.Error(), "usage: entire graph setup "+action+" <host> [--repo path] [--dry-run]") {
			t.Errorf("extra arguments for %s: %v", action, err)
		}
	}
	if len(hostTree(t, repo)) != 1 || len(hostTree(t, home)) != 1 {
		t.Fatal("a refused request wrote files")
	}
}

func TestSetupHostMixedRepoSpellings(t *testing.T) {
	t.Parallel()
	a, b := t.TempDir(), t.TempDir()
	for _, repo := range []string{a, b} {
		if err := Run(t.Context(), Options{}, []string{"setup", "install", "codex", "--repo", repo}); err != nil {
			t.Fatal(err)
		}
	}
	first, second := hostTree(t, a), hostTree(t, b)
	for _, flags := range [][]string{{"--repo", a, "-repo", b}, {"-repo=" + a, "--repo=" + b}} {
		err := Run(t.Context(), Options{}, append([]string{"setup", "uninstall", "codex"}, flags...))
		if err == nil || !strings.Contains(err.Error(), "only once") ||
			!maps.Equal(first, hostTree(t, a)) || !maps.Equal(second, hostTree(t, b)) {
			t.Fatalf("ambiguous repo %q: %v", flags, err)
		}
	}
}

func TestSetupHostExplicitEmptyRepo(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	opts := Options{Env: EntireEnv{RepoRoot: repo}}
	for _, action := range []string{"install", "uninstall"} {
		if action == "uninstall" {
			if err := Run(t.Context(), opts, []string{"setup", "install", "codex", "--repo", repo}); err != nil {
				t.Fatal(err)
			}
		}
		before := hostTree(t, repo)
		for _, extra := range [][]string{{"--repo="}, {"--repo", ""}, {"--repo= "}} {
			err := Run(t.Context(), opts, append([]string{"setup", action, "codex"}, extra...))
			if err == nil || !strings.Contains(err.Error(), "non-empty project root") || !maps.Equal(before, hostTree(t, repo)) {
				t.Fatalf("%s %q fell back to the implicit root", action, extra)
			}
		}
	}
}

func TestSetupHostHelp(t *testing.T) {
	t.Parallel()
	for _, args := range [][]string{{"help", "setup"}, {"setup", "--help"}} {
		var out bytes.Buffer
		if err := Run(t.Context(), Options{Stdout: &out}, args); err != nil {
			t.Fatalf("%v: %v", args, err)
		}
		for _, want := range []string{
			"entire graph setup detect",
			"entire graph setup install codex [--repo path] [--dry-run]",
			"entire graph setup uninstall codex [--repo path] [--dry-run]",
			"AGENTS.md and .entire/agent-guide.md",
			"leaves CLAUDE.md, Claude Code settings and .git/info/exclude alone",
			"For standard setup, --dry-run",
		} {
			if !strings.Contains(out.String(), want) {
				t.Errorf("%v help missing %q", args, want)
			}
		}
	}
}

func nestedHostRepos(t *testing.T) (outer, inner string) {
	t.Helper()
	outer = filepath.Join(t.TempDir(), "outer's project")
	inner = filepath.Join(outer, "inner")
	for _, root := range []string{outer, inner} {
		if err := os.MkdirAll(filepath.Join(root, ".git"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("GIT_CEILING_DIRECTORIES", filepath.Dir(outer))
	return outer, inner
}

func TestSetupHostNestedDryRun(t *testing.T) {
	outer, inner := nestedHostRepos(t)
	t.Setenv("NO_COLOR", "")
	t.Setenv("FORCE_COLOR", "")
	before := hostTree(t, outer)
	for _, tc := range []struct{ force, prefix string }{
		{"", "warning: "},
		{"1", "\x1b[33mwarning:\x1b[0m "},
	} {
		t.Setenv("ENTIRE_GRAPH_FORCE_COLOR", tc.force)
		for _, action := range []string{"install", "uninstall"} {
			var warning bytes.Buffer
			opts := Options{Env: EntireEnv{RepoRoot: inner}, Stderr: &warning}
			err := Run(t.Context(), opts, []string{"setup", action, "codex", "--dry-run"})
			want := "entire graph setup " + action + " codex --dry-run --repo " + shellQuotedRepoDir(outer)
			if err != nil || !strings.Contains(warning.String(), want) || !maps.Equal(before, hostTree(t, outer)) {
				t.Fatalf("unsafe nested preview: %v, %s", err, &warning)
			}
			if !strings.HasPrefix(warning.String(), tc.prefix) {
				t.Errorf("%s warning prefix: got %q, want %q", action, warning.String(), tc.prefix)
			}
		}
	}
}

func TestSetupHostCanceledAtNestedWarning(t *testing.T) {
	for _, action := range []string{"install", "uninstall"} {
		t.Run(action, func(t *testing.T) {
			outer, inner := nestedHostRepos(t)
			if action == "uninstall" {
				if err := Run(t.Context(), Options{}, []string{"setup", "install", "codex", "--repo", inner}); err != nil {
					t.Fatal(err)
				}
			}
			before := hostTree(t, outer)
			args := []string{"setup", action, "codex"}
			sink := newStalledPipe()
			defer close(sink.release)
			opts := Options{Env: EntireEnv{RepoRoot: inner}, Stderr: sink}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			done := make(chan error, 1)
			go func() { done <- Run(ctx, opts, args) }()
			select {
			case <-sink.entered:
			case err := <-done:
				t.Fatalf("returned before the warning: %v", err)
			case <-time.After(30 * time.Second):
				t.Fatal("never reached the nested warning")
			}
			if !maps.Equal(before, hostTree(t, outer)) {
				t.Fatal("changed the checkout before warning")
			}
			cancel()
			select {
			case err := <-done:
				if !errors.Is(err, context.Canceled) {
					t.Fatalf("got %v, want context cancellation", err)
				}
			case <-time.After(10 * time.Second):
				t.Fatal("cancellation did not interrupt the blocked warning")
			}
			if !maps.Equal(before, hostTree(t, outer)) {
				t.Fatal("cancellation at the warning changed paths or file contents")
			}
		})
	}
}

func TestSetupHostWarningWriteFailure(t *testing.T) {
	outer, inner := nestedHostRepos(t)
	before := hostTree(t, outer)
	reader, writer := io.Pipe()
	reader.Close()
	defer writer.Close()
	opts := Options{Env: EntireEnv{RepoRoot: inner}, Stderr: writer}
	err := Run(t.Context(), opts, []string{"setup", "install", "codex"})
	if !errors.Is(err, io.ErrClosedPipe) || !maps.Equal(before, hostTree(t, outer)) {
		t.Fatalf("expected a failed warning to prevent installation, got %v", err)
	}
}

func TestSetupHostCanceledWithoutWarning(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	before := hostTree(t, repo)
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	err := Run(ctx, Options{}, []string{"setup", "install", "codex", "--repo", repo})
	if !errors.Is(err, context.Canceled) || !maps.Equal(before, hostTree(t, repo)) {
		t.Fatalf("expected cancellation before installation, got %v", err)
	}
}

func TestSetupHostNestedWarningEscapesPaths(t *testing.T) {
	t.Setenv("NO_COLOR", "")
	t.Setenv("FORCE_COLOR", "")
	// Render directly so these cases also run on filesystems that prohibit
	// control characters in directory names.
	for _, tc := range []struct{ force, prefix string }{
		{"", "warning: "},
		{"1", "\x1b[33mwarning:\x1b[0m "},
	} {
		t.Setenv("ENTIRE_GRAPH_FORCE_COLOR", tc.force)
		for _, action := range []string{"install", "uninstall"} {
			for _, path := range []struct{ raw, shown string }{
				{"a\nb", "a\\x0ab"},
				{"a\rb", "a\\x0db"},
				{"a\tb", "a\\x09b"},
				{"a\x1b", "a\\x1b"},
				{"a\u009bb", "a\\u009bb"},
				{"a\u2028b", "a\\u2028b"},
				{"a\u202eb", "a\\u202eb"},
			} {
				var warning bytes.Buffer
				if err := warnNestedHostRepo(&warning, path.raw+"/inner", path.raw, action+" codex --dry-run"); err != nil {
					t.Fatal(err)
				}
				want := tc.prefix + path.shown + "/inner is a git repository inside " + path.shown +
					". To target the outer repository, pass its path explicitly with --repo.\n"
				if got := warning.String(); got != want {
					t.Errorf("%s with %q: got %q, want %q", action, path.raw, got, want)
				}
			}
		}
	}
}
