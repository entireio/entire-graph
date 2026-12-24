package agentsetup

import (
	"bytes"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func graphRender() (string, error) {
	return renderActivation(map[string]bool{"graph": true}, ModeNormal), nil
}

// installTargetsForTest lists the files a graph install manages, for inode comparison.
var installTargetsForTest = []string{Path, "AGENTS.md", "CLAUDE.md"}

func statAllForTest(t *testing.T, repo string, names []string) map[string]os.FileInfo {
	t.Helper()
	infos := map[string]os.FileInfo{}
	for _, name := range names {
		info, err := os.Stat(filepath.Join(repo, name))
		if err != nil {
			t.Fatalf("stat %s: %v", name, err)
		}
		infos[name] = info
	}
	return infos
}

func requireSameInodes(t *testing.T, repo string, before map[string]os.FileInfo) {
	t.Helper()
	for name, info := range before {
		now, err := os.Stat(filepath.Join(repo, name))
		if err != nil {
			t.Fatalf("stat %s: %v", name, err)
		}
		if !os.SameFile(info, now) || !info.ModTime().Equal(now.ModTime()) {
			t.Errorf("%s was rewritten by a run that had nothing to change", name)
		}
	}
}

// TestInstallSecondRunKeepsEveryInode catches a rerun that reports "already current" and still
// replaces identical files: every managed file, the legacy redirects included, keeps its inode.
func TestInstallSecondRunKeepsEveryInode(t *testing.T) {
	t.Parallel()
	for name, claude := range map[string]string{
		"pointer in both":          "",
		"CLAUDE.md imports AGENTS": "@AGENTS.md\n",
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			repo := t.TempDir()
			mkdirAllForTest(t, filepath.Join(repo, ".entire"))
			writeFileForTest(t, filepath.Join(repo, ".entire", "graph-agent.md"), legacyRedirect)
			if claude != "" {
				writeFileForTest(t, filepath.Join(repo, "CLAUDE.md"), claude)
			}
			if err := Install(repo, graphRender, &bytes.Buffer{}); err != nil {
				t.Fatal(err)
			}
			names := append([]string{".entire/graph-agent.md"}, installTargetsForTest...)
			before := statAllForTest(t, repo, names)
			var out bytes.Buffer
			report, err := InstallReported(repo, graphRender)
			if err != nil {
				t.Fatal(err)
			}
			if len(report.Changed) != 0 {
				t.Errorf("second run changed %v", report.Changed)
			}
			if err := Install(repo, graphRender, &out); err != nil {
				t.Fatal(err)
			}
			if out.Len() != 0 {
				t.Errorf("a run that wrote nothing printed %q", out.String())
			}
			requireSameInodes(t, repo, before)
		})
	}
}

// TestInstallKeepsAManagedBlockPaddedWithBlankLines catches setup fighting a Markdown formatter:
// blank lines added at the edges of the managed block, or CRLF line endings, are the same block
// and are kept; a changed line inside it is not, and is rewritten.
func TestInstallKeepsAManagedBlockPaddedWithBlankLines(t *testing.T) {
	t.Parallel()
	inner := strings.TrimSuffix(strings.TrimPrefix(Pointer, agentPointerBegin+"\n"), agentPointerEnd+"\n")
	for _, tc := range []struct {
		name, agents string
		keep         bool
	}{
		{"formatter padding", "# Notes\n\n" + agentPointerBegin + "\n\n" + inner + "\n" + agentPointerEnd + "\n", true},
		{"several blank lines and spaces", "# Notes\n\n" + agentPointerBegin + "\n \n\n" + inner + "\n\n\n" + agentPointerEnd + "\n", true},
		{"CRLF line endings", strings.ReplaceAll("# Notes\r\n\r\n"+Pointer, "\n", "\r\n"), true},
		{"control: the canonical block", "# Notes\n\n" + Pointer, true},
		{"negative: a changed line inside the block", "# Notes\n\n" + agentPointerBegin + "\nRead something else.\n" + agentPointerEnd + "\n", false},
		{"negative: a blank line between the block's lines", "# Notes\n\n" + agentPointerBegin + "\n" + strings.Replace(inner, "\n", "\n\n", 1) + agentPointerEnd + "\n", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			repo := t.TempDir()
			writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), tc.agents)
			writeFileForTest(t, filepath.Join(repo, "CLAUDE.md"), "@AGENTS.md\n\n"+testInheritedAgentPointerBlock)
			mkdirAllForTest(t, filepath.Join(repo, ".entire"))
			guide, _ := graphRender()
			writeFileForTest(t, filepath.Join(repo, Path), guide)
			before := statAllForTest(t, repo, installTargetsForTest)
			if err := Install(repo, graphRender, &bytes.Buffer{}); err != nil {
				t.Fatal(err)
			}
			got, err := os.ReadFile(filepath.Join(repo, "AGENTS.md"))
			if err != nil {
				t.Fatal(err)
			}
			if tc.keep {
				if string(got) != tc.agents {
					t.Fatalf("AGENTS.md changed:\n%q\nwant\n%q", got, tc.agents)
				}
				requireSameInodes(t, repo, before)
				return
			}
			if want := "# Notes\n\n" + Pointer; string(got) != want {
				t.Fatalf("AGENTS.md = %q, want the canonical block %q", got, want)
			}
		})
	}
}

// TestInstallRefusesNonUTF8InstructionFiles catches the UTF-8 block appended to a UTF-16
// CLAUDE.md, which leaves a file in no encoding: the file is refused before anything is written.
func TestInstallRefusesNonUTF8InstructionFiles(t *testing.T) {
	t.Parallel()
	utf16 := func(bom []byte, text string) string {
		out := append([]byte{}, bom...)
		for _, c := range []byte(text) {
			out = append(out, c, 0)
		}
		return string(out)
	}
	for _, tc := range []struct {
		name, content string
		refused       bool
	}{
		{"UTF-16LE with a byte-order mark", utf16([]byte{0xff, 0xfe}, "# Notes\n"), true},
		{"UTF-16BE byte-order mark", "\xfe\xff\x00#\x00\n", true},
		{"UTF-16LE without a byte-order mark", utf16(nil, "# Notes\n"), true},
		{"Latin-1 bytes", "# Caf\xe9\n", true},
		{"control: UTF-8 with a byte-order mark", "\xef\xbb\xbf# Café\n", false},
		{"control: plain UTF-8", "# Café ✓\n", false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			repo := t.TempDir()
			path := filepath.Join(repo, "CLAUDE.md")
			writeFileForTest(t, path, tc.content)
			err := Install(repo, graphRender, &bytes.Buffer{})
			got, readErr := os.ReadFile(path)
			if readErr != nil {
				t.Fatal(readErr)
			}
			if !tc.refused {
				if err != nil {
					t.Fatalf("UTF-8 file refused: %v", err)
				}
				if !strings.HasPrefix(string(got), tc.content) {
					t.Fatalf("CLAUDE.md lost its text: %q", got)
				}
				return
			}
			if err == nil || !strings.Contains(err.Error(), "not UTF-8 text") {
				t.Fatalf("Install = %v, want a refusal naming the encoding", err)
			}
			if string(got) != tc.content {
				t.Fatalf("refused file was modified: %q", got)
			}
			if _, err := os.Stat(filepath.Join(repo, Path)); !os.IsNotExist(err) {
				t.Fatalf("guide written before the refusal: %v", err)
			}
		})
	}
}

// TestInstallReportsGuideEdits catches hand edits to the guide overwritten without a word: an
// edited guide is reported, while a rerun or a mode switch, which replace only generated text, is
// not.
func TestInstallReportsGuideEdits(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	if _, err := InstallReported(repo, graphRender); err != nil {
		t.Fatal(err)
	}
	strict := func() (string, error) { return renderActivation(map[string]bool{"graph": true}, ModeStrict), nil }
	report, err := InstallReported(repo, strict)
	if err != nil {
		t.Fatal(err)
	}
	if len(report.Changed) == 0 || report.GuideEditsOverwritten {
		t.Fatalf("a mode switch: %+v, want a change without edits overwritten", report)
	}
	guide := filepath.Join(repo, Path)
	content, err := os.ReadFile(guide)
	if err != nil {
		t.Fatal(err)
	}
	writeFileForTest(t, guide, string(content)+"\nAlways run make lint.\n")
	report, err = InstallReported(repo, strict)
	if err != nil {
		t.Fatal(err)
	}
	if !report.GuideEditsOverwritten {
		t.Fatalf("hand edits overwritten without a report: %+v", report)
	}
	report, err = InstallReported(repo, strict)
	if err != nil {
		t.Fatal(err)
	}
	if len(report.Changed) != 0 || report.GuideEditsOverwritten {
		t.Fatalf("a rerun: %+v, want nothing", report)
	}
}

// TestInstallKeepsACRLFCheckout catches git's core.autocrlf checkout of a committed guide and
// legacy redirect being rewritten, and reported as hand edits, on every run.
func TestInstallKeepsACRLFCheckout(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	mkdirAllForTest(t, filepath.Join(repo, ".entire"))
	writeFileForTest(t, filepath.Join(repo, ".entire", "graph-agent.md"), legacyRedirect)
	if _, err := InstallReported(repo, graphRender); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{Path, ".entire/graph-agent.md", "AGENTS.md"} {
		path := filepath.Join(repo, name)
		content, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		writeFileForTest(t, path, strings.ReplaceAll(string(content), "\n", "\r\n"))
	}
	before := statAllForTest(t, repo, []string{Path, ".entire/graph-agent.md", "AGENTS.md"})
	report, err := InstallReported(repo, graphRender)
	if err != nil {
		t.Fatal(err)
	}
	if len(report.Changed) != 0 || report.GuideEditsOverwritten {
		t.Fatalf("a CRLF checkout: %+v, want nothing", report)
	}
	requireSameInodes(t, repo, before)
}

// TestResolveRootNeverTakesTheHomeFolder catches setup run in a plain subfolder of a home folder
// under git writing into the home folder: neither the walk nor the host root may answer with the
// home folder, while an explicit root may, and a project under it is still found.
func TestResolveRootNeverTakesTheHomeFolder(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("GIT_CEILING_DIRECTORIES", filepath.Dir(home))
	mkdirAllForTest(t, filepath.Join(home, ".git"))
	plain := filepath.Join(home, "notes", "deep")
	project := filepath.Join(home, "src", "project")
	mkdirAllForTest(t, plain)
	mkdirAllForTest(t, filepath.Join(project, ".git"))
	sub := filepath.Join(project, "pkg")
	mkdirAllForTest(t, sub)

	for _, tc := range []struct {
		name, cwd, explicit, host string
		wantRoot                  string
		wantSkipped               bool
	}{
		{"walk from a plain subfolder", plain, "", "", "", true},
		{"walk from the home folder itself", home, "", "", "", true},
		{"host root is the home folder", plain, "", home, "", true},
		{"explicit --repo names the home folder", plain, home, "", home, false},
		{"control: a project under the home folder", sub, "", "", project, false},
		{"control: host root is a project", plain, "", project, project, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Chdir(tc.cwd)
			root, skipped, err := ResolveRoot(tc.explicit, tc.host)
			if err != nil {
				t.Fatal(err)
			}
			if !sameDirForTest(root, tc.wantRoot) {
				t.Errorf("root = %q, want %q", root, tc.wantRoot)
			}
			if (skipped != "") != tc.wantSkipped {
				t.Errorf("skipped home = %q, want skipped: %v", skipped, tc.wantSkipped)
			}
			if legacy, err := Context(tc.explicit, tc.host); err != nil || legacy != root {
				t.Errorf("Context = %q, %v; want %q", legacy, err, root)
			}
		})
	}
}

func sameDirForTest(a, b string) bool {
	if a == "" || b == "" {
		return a == b
	}
	ai, err := os.Stat(a)
	if err != nil {
		return false
	}
	bi, err := os.Stat(b)
	return err == nil && os.SameFile(ai, bi)
}

// TestClaudeLocalSettingsRootFindsTheMainCheckout catches setup writing the hook into a linked
// worktree's own settings.local.json, which Claude Code does not read there: a linked worktree
// answers with its main checkout (except on Windows), anything else with itself.
func TestClaudeLocalSettingsRootFindsTheMainCheckout(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	main := filepath.Join(t.TempDir(), "main")
	worktree := filepath.Join(filepath.Dir(main), "linked")
	git := func(dir string, args ...string) {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-c", "user.name=t", "-c", "user.email=t@example.invalid"}, args...)...)
		cmd.Dir = dir
		cmd.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL="+os.DevNull)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	mkdirAllForTest(t, main)
	git(main, "init", "-q")
	git(main, "commit", "-q", "--allow-empty", "-m", "init")
	git(main, "worktree", "add", "-q", worktree)

	want := main
	if runtime.GOOS == "windows" {
		want = worktree
	}
	if got := ClaudeLocalSettingsRoot(worktree); !sameDirForTest(got, want) {
		t.Errorf("linked worktree: %q, want %q", got, want)
	}
	if got := ClaudeLocalSettingsRoot(main); got != main {
		t.Errorf("control, main checkout: %q, want itself", got)
	}
	// A submodule's .git file names a git directory without a commondir.
	submodule := t.TempDir()
	gitDir := filepath.Join(t.TempDir(), "modules", "sub")
	mkdirAllForTest(t, gitDir)
	writeFileForTest(t, filepath.Join(submodule, ".git"), "gitdir: "+gitDir+"\n")
	if got := ClaudeLocalSettingsRoot(submodule); got != submodule {
		t.Errorf("negative, submodule: %q, want itself", got)
	}
	plain := t.TempDir()
	if got := ClaudeLocalSettingsRoot(plain); got != plain {
		t.Errorf("negative, not a repository: %q, want itself", got)
	}
}

// TestActiveStatusLineInReadsTheLocalFileUnderLocalRoot: in a linked worktree the local scope is
// the main checkout's settings.local.json, the shared scope stays the worktree's own.
func TestActiveStatusLineInReadsTheLocalFileUnderLocalRoot(t *testing.T) {
	t.Parallel()
	worktree, main := t.TempDir(), t.TempDir()
	mkdirAllForTest(t, filepath.Join(main, ".claude"))
	writeFileForTest(t, filepath.Join(main, ".claude", "settings.local.json"), `{"statusLine":{"type":"command","command":"entire graph statusline"}}`)
	path, kind, err := ActiveStatusLineIn(worktree, main, "")
	if err != nil || kind != StatusLineOurs || path != filepath.Join(main, ".claude", "settings.local.json") {
		t.Fatalf("ActiveStatusLineIn = %q, %v, %v", path, kind, err)
	}
	if path, _, err := ActiveStatusLine(worktree, ""); err != nil || path != "" {
		t.Fatalf("control, ActiveStatusLine on the worktree alone = %q, %v", path, err)
	}
}

// TestLegacyShimCommandOnlyMatchesTheShimAlone catches a user's wrapper around the legacy script
// taken for the legacy line, which --statusline then replaces: only the script on its own, as the
// docs and the plugin manifest wrote it, is legacy.
func TestLegacyShimCommandOnlyMatchesTheShimAlone(t *testing.T) {
	t.Parallel()
	for command, want := range map[string]bool{
		"sh /opt/entire-graph/scripts/entire-graph-statusline.sh":           true,
		`sh "$CLAUDE_PLUGIN_ROOT/scripts/entire-graph-statusline.sh"`:       true,
		"/usr/local/bin/bash '/path with space/entire-graph-statusline.sh'": true,
		"~/scripts/entire-graph-statusline.sh":                              true,
		"bash -c 'echo hi; sh ~/x/entire-graph-statusline.sh'":              false,
		"sh ~/x/entire-graph-statusline.sh | sed s/a/b/":                    false,
		"my-status && sh ~/x/entire-graph-statusline.sh":                    false,
		"sh ~/x/entire-graph-statusline.sh --compact":                       false,
		"python3 wrap.py ~/x/entire-graph-statusline.sh":                    false,
		`sh "$(dirname $0)/entire-graph-statusline.sh"`:                     false,
		"sh ~/x/entire-graph-statusline.sh.bak":                             false,
		"":                                                                  false,
	} {
		if got := isLegacyShimCommand(command); got != want {
			t.Errorf("isLegacyShimCommand(%q) = %v, want %v", command, got, want)
		}
	}
}

// TestInstallLeavesReadOnlyUnchangedFilesAlone catches a write attempted on a file setup has
// nothing to change: read-only targets holding the rendered bytes must not fail the run, while a
// read-only target that does need a change still fails rather than being bypassed.
func TestInstallLeavesReadOnlyUnchangedFilesAlone(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	mkdirAllForTest(t, filepath.Join(repo, ".entire"))
	writeFileForTest(t, filepath.Join(repo, ".entire", "graph-agent.md"), legacyRedirect)
	if err := Install(repo, graphRender, &bytes.Buffer{}); err != nil {
		t.Fatal(err)
	}
	names := append([]string{".entire/graph-agent.md"}, installTargetsForTest...)
	for _, name := range names {
		path := filepath.Join(repo, name)
		if err := os.Chmod(path, 0o444); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.Chmod(path, 0o644) })
	}
	before := statAllForTest(t, repo, names)
	report, err := InstallReported(repo, graphRender)
	if err != nil {
		t.Fatalf("unchanged read-only files: %v", err)
	}
	if len(report.Changed) != 0 {
		t.Fatalf("changed %v", report.Changed)
	}
	requireSameInodes(t, repo, before)

	if runtime.GOOS == "windows" || os.Geteuid() == 0 {
		return // the read-only bit does not stop this process from opening for writing
	}
	strict := func() (string, error) { return renderActivation(map[string]bool{"graph": true}, ModeStrict), nil }
	if err := Install(repo, strict, &bytes.Buffer{}); err == nil {
		t.Fatal("control: a read-only guide that needs a change must still fail")
	}
}

// TestClaudeLocalSettingsRootNeverTheHomeFolder catches a linked worktree of a home-folder
// repository sending the hook into the home folder: there the worktree's own file is used.
func TestClaudeLocalSettingsRootNeverTheHomeFolder(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("on Windows the worktree's own file is used anyway")
	}
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	base := t.TempDir()
	home := filepath.Join(base, "home")
	worktree := filepath.Join(base, "linked")
	mkdirAllForTest(t, home)
	git := func(dir string, args ...string) {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-c", "user.name=t", "-c", "user.email=t@example.invalid"}, args...)...)
		cmd.Dir = dir
		cmd.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL="+os.DevNull)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	git(home, "init", "-q")
	git(home, "commit", "-q", "--allow-empty", "-m", "init")
	git(home, "worktree", "add", "-q", worktree)
	if got := ClaudeLocalSettingsRoot(worktree); !sameDirForTest(got, home) {
		t.Fatalf("control, main checkout not the home folder: %q, want %q", got, home)
	}
	t.Setenv("HOME", home)
	if got := ClaudeLocalSettingsRoot(worktree); got != worktree {
		t.Fatalf("main checkout is the home folder: %q, want the worktree %q", got, worktree)
	}
}
