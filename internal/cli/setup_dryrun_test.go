package cli

import (
	"bytes"
	"context"
	"crypto/sha256"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

// treeEntry is what a test can observe of one path without trusting setup's own report.
type treeEntry struct {
	info    os.FileInfo
	content [sha256.Size]byte
	link    string
}

// snapshotTree records every entry under each root, .git included, so a write anywhere a real run
// could reach (the clone's info/exclude, a main checkout's settings) is seen.
func snapshotTree(t *testing.T, roots ...string) map[string]treeEntry {
	t.Helper()
	entries := map[string]treeEntry{}
	for _, root := range roots {
		err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			info, err := os.Lstat(path)
			if err != nil {
				return err
			}
			entry := treeEntry{info: info}
			switch {
			case info.Mode().IsRegular():
				content, err := os.ReadFile(path)
				if err != nil {
					return err
				}
				entry.content = sha256.Sum256(content)
			case info.Mode()&os.ModeSymlink != 0:
				if entry.link, err = os.Readlink(path); err != nil {
					return err
				}
			}
			if info.IsDir() {
				path += string(filepath.Separator)
			}
			entries[path] = entry
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
	}
	return entries
}

// touchedPaths is every path created, removed or rewritten between two snapshots. A directory
// counts when it appears or goes; its mtime moves whenever an entry in it does. A file counts when
// its inode, size, mode, mtime, content or link target changed: a rewrite with equal bytes is a
// touch too.
func touchedPaths(before, after map[string]treeEntry) map[string]bool {
	touched := map[string]bool{}
	for path, next := range after {
		old, existed := before[path]
		switch {
		case !existed:
			touched[path] = true
		case next.info.IsDir():
		case !os.SameFile(old.info, next.info), old.info.Size() != next.info.Size(), old.info.Mode() != next.info.Mode(),
			!old.info.ModTime().Equal(next.info.ModTime()), old.content != next.content, old.link != next.link:
			touched[path] = true
		}
	}
	for path := range before {
		if _, exists := after[path]; !exists {
			touched[path] = true
		}
	}
	return touched
}

// treeDifferences reports the paths whose entries differ at all, directory mtimes included.
func treeDifferences(before, after map[string]treeEntry) []string {
	var differ []string
	for path, next := range after {
		old, existed := before[path]
		if !existed || !old.info.ModTime().Equal(next.info.ModTime()) || !os.SameFile(old.info, next.info) ||
			old.content != next.content || old.link != next.link {
			differ = append(differ, path)
		}
	}
	for path := range before {
		if _, exists := after[path]; !exists {
			differ = append(differ, path)
		}
	}
	slices.Sort(differ)
	return differ
}

// parseDryRun reads setup --dry-run's listing: path -> whether it is a create.
func parseDryRun(t *testing.T, out string) map[string]bool {
	t.Helper()
	planned := map[string]bool{}
	for _, line := range strings.Split(out, "\n") {
		if verb, path, ok := strings.Cut(strings.TrimPrefix(line, "  "), " "); ok && strings.HasPrefix(line, "  ") {
			switch verb {
			case "create", "update":
				planned[path] = verb == "create"
			default:
				t.Fatalf("unexpected plan line %q", line)
			}
		}
	}
	return planned
}

func runSetupOutputForTest(t *testing.T, home func() string, repo string, extra ...string) string {
	t.Helper()
	var out, errOut bytes.Buffer
	args := append([]string{"setup", "--repo", repo}, extra...)
	if err := Run(context.Background(), Options{Stdout: &out, Stderr: &errOut, homeDir: home}, args); err != nil {
		t.Fatalf("setup %v: %v\n%s%s", extra, err, out.String(), errOut.String())
	}
	return out.String()
}

func symlinkOrSkip(t *testing.T, target, link string) {
	t.Helper()
	if err := os.Symlink(target, link); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
}

// TestSetupDryRunListsExactlyWhatARealRunTouches is the trail's done-when check: on each fixture,
// setup --dry-run writes nothing, and the paths it lists, with create or update, are exactly the
// paths the real run that follows creates or changes. The last fixture is the negative control: a
// repository already set up plans nothing and the real run touches nothing.
func TestSetupDryRunListsExactlyWhatARealRunTouches(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name  string
		flags []string
		// build returns the repository setup is pointed at and the roots to watch.
		build func(t *testing.T, home func() string) (string, []string)
		// want lists repository-relative paths (directories end in "/") the plan must name, to
		// keep the comparison from passing on two empty sets.
		want []string
	}{
		{
			name:  "fresh checkout, every step",
			flags: []string{"--statusline"},
			build: func(t *testing.T, _ func() string) (string, []string) {
				repo := quietGitRepoForTest(t, canonicalTempDir(t))
				return repo, []string{repo}
			},
			want: []string{".entire/", agentsetup.Path, "AGENTS.md", "CLAUDE.md", ".claude/", agentsetup.ClaudeLocalSettings, ".git/info/exclude"},
		},
		{
			name: "existing instructions, alias, legacy guide and settings",
			build: func(t *testing.T, _ func() string) (string, []string) {
				repo := quietGitRepoForTest(t, canonicalTempDir(t))
				writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), "# Notes\n\nKeep this.\n")
				symlinkOrSkip(t, "AGENTS.md", filepath.Join(repo, "CLAUDE.md"))
				writeFileForTest(t, filepath.Join(repo, ".entire", "graph-agent.md"), agentsetup.GraphGuide)
				writeLocalSettings(t, repo, "{\"permissions\": {\"allow\": []}}\n")
				writeFileForTest(t, filepath.Join(repo, ".gitignore"), "/.claude/settings.local.json\n")
				return repo, []string{repo}
			},
			want: []string{agentsetup.Path, ".entire/graph-agent.md", "AGENTS.md", agentsetup.ClaudeLocalSettings},
		},
		{
			name: "dangling CLAUDE.md alias of a missing AGENTS.md",
			build: func(t *testing.T, _ func() string) (string, []string) {
				repo := quietGitRepoForTest(t, canonicalTempDir(t))
				symlinkOrSkip(t, "AGENTS.md", filepath.Join(repo, "CLAUDE.md"))
				return repo, []string{repo}
			},
			want: []string{".entire/", agentsetup.Path, "AGENTS.md"},
		},
		{
			name: "linked worktree, settings in the main checkout",
			build: func(t *testing.T, _ func() string) (string, []string) {
				base := canonicalTempDir(t)
				main := quietGitRepoForTest(t, filepath.Join(base, "main"))
				worktree := filepath.Join(base, "linked")
				gitForTest(t, main, "worktree", "add", "-q", worktree)
				return worktree, []string{main, worktree}
			},
			want: []string{".entire/", agentsetup.Path, "AGENTS.md", "CLAUDE.md"},
		},
		{
			name:  "negative control: already set up",
			flags: []string{"--statusline"},
			build: func(t *testing.T, home func() string) (string, []string) {
				repo := quietGitRepoForTest(t, canonicalTempDir(t))
				runSetupOutputForTest(t, home, repo, "--statusline")
				return repo, []string{repo}
			},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			home := tempHome(t)
			repo, roots := tc.build(t, home)
			before := snapshotTree(t, roots...)
			out := runSetupOutputForTest(t, home, repo, append([]string{"--dry-run"}, tc.flags...)...)
			if differ := treeDifferences(before, snapshotTree(t, roots...)); len(differ) != 0 {
				t.Fatalf("--dry-run wrote %v\n%s", differ, out)
			}
			planned := parseDryRun(t, out)
			for _, rel := range tc.want {
				path := filepath.Join(repo, filepath.FromSlash(rel))
				if strings.HasSuffix(rel, "/") {
					path += string(filepath.Separator)
				}
				if _, ok := planned[path]; !ok && !slices.ContainsFunc(roots, func(root string) bool {
					_, ok := planned[filepath.Join(root, filepath.FromSlash(rel))]
					return ok
				}) {
					t.Errorf("plan does not name %s\n%s", rel, out)
				}
			}
			if len(tc.want) == 0 && !strings.Contains(out, "would change nothing") {
				t.Errorf("an empty plan does not say so\n%s", out)
			}

			runOut := runSetupOutputForTest(t, home, repo, tc.flags...)
			after := snapshotTree(t, roots...)
			touched := touchedPaths(before, after)
			for path, create := range planned {
				if !touched[path] {
					t.Errorf("planned %s, which the real run left alone", path)
				}
				if _, existed := before[path]; create == existed {
					t.Errorf("planned %s as create=%v, but it existed before: %v", path, create, existed)
				}
			}
			for path := range touched {
				if _, ok := planned[path]; !ok {
					t.Errorf("the real run touched %s, which the plan does not list", path)
				}
			}
			if t.Failed() {
				t.Logf("dry run:\n%s\nreal run:\n%s", out, runOut)
			}
		})
	}
}

// TestSetupDryRunNamesTheUndecidedStatusLine: a dry run never asks, so a status line an
// interactive setup would ask about is named as undecided rather than silently left out, and a
// flag decides it.
func TestSetupDryRunNamesTheUndecidedStatusLine(t *testing.T) {
	t.Parallel()
	home := tempHome(t)
	repo := quietGitRepoForTest(t, canonicalTempDir(t))
	out, err := runSetupInteractive(t, home, repo, "y\n", "--dry-run")
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(out, statusLinePrompt) {
		t.Fatalf("--dry-run asked about the status line\n%s", out)
	}
	if !strings.Contains(out, "status line: not listed") {
		t.Fatalf("--dry-run did not name the undecided status line\n%s", out)
	}
	if got := localStatusLine(t, repo); got != nil {
		t.Fatalf("--dry-run wrote a status line %v", got)
	}
	for _, flag := range []string{"--statusline", "--no-statusline"} {
		if out := runSetupOutputForTest(t, home, repo, "--dry-run", flag); strings.Contains(out, "status line: not listed") {
			t.Errorf("with %s the status line is decided, but the dry run calls it undecided\n%s", flag, out)
		}
	}
}

// TestSetupDryRunRefusesWhatSetupRefuses: the dry run runs setup's preflight, so a repository
// setup refuses is refused with the same error and nothing listed.
func TestSetupDryRunRefusesWhatSetupRefuses(t *testing.T) {
	t.Parallel()
	home := tempHome(t)
	repo := quietGitRepoForTest(t, canonicalTempDir(t))
	writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), "<!-- entire-graph:begin -->\nno end marker\n")
	var dryOut, realOut bytes.Buffer
	dryErr := Run(context.Background(), Options{Stdout: &dryOut, Stderr: &dryOut, homeDir: home}, []string{"setup", "--repo", repo, "--dry-run"})
	realErr := Run(context.Background(), Options{Stdout: &realOut, Stderr: &realOut, homeDir: home}, []string{"setup", "--repo", repo})
	if dryErr == nil || realErr == nil || dryErr.Error() != realErr.Error() {
		t.Fatalf("dry run error %v, real run error %v", dryErr, realErr)
	}
	if strings.Contains(dryOut.String(), "  create ") {
		t.Fatalf("a refused dry run listed writes\n%s", dryOut.String())
	}
}

func writeFileForTest(t *testing.T, path, content string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

// canonicalTempDir is a temp dir spelled with its symlinks resolved (macOS's /var is a link to
// /private/var). setup names a linked worktree's main checkout by its resolved path, and the
// comparison is by path.
func canonicalTempDir(t *testing.T) string {
	t.Helper()
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return dir
}

// quietGitRepoForTest is realGitRepoForTest with git's automatic maintenance off before the first
// commit. Left on, a commit can start a detached maintenance run that writes under .git/objects
// while a snapshot is taken, which would read as a write by setup.
func quietGitRepoForTest(t *testing.T, dir string) string {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git not installed")
	}
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	gitForTest(t, dir, "init", "-q")
	gitForTest(t, dir, "config", "maintenance.auto", "false")
	gitForTest(t, dir, "config", "gc.auto", "0")
	gitForTest(t, dir, "config", "gc.autoDetach", "false")
	gitForTest(t, dir, "commit", "-q", "--allow-empty", "-m", "init")
	return dir
}

// TestSetupDryRunEscapesRepositoryPaths: a listed path can be a symlink's landing name, which the
// repository chooses, so it is escaped before it reaches the terminal.
func TestSetupDryRunEscapesRepositoryPaths(t *testing.T) {
	t.Parallel()
	if runtime.GOOS == "windows" {
		t.Skip("Windows file names cannot hold control characters")
	}
	home := tempHome(t)
	repo := quietGitRepoForTest(t, canonicalTempDir(t))
	symlinkOrSkip(t, "\x1b]52;c;aGk=\x07AGENTS.md", filepath.Join(repo, "AGENTS.md"))
	var out bytes.Buffer
	_ = Run(context.Background(), Options{Stdout: &out, Stderr: &out, homeDir: home}, []string{"setup", "--repo", repo, "--dry-run", "--no-statusline"})
	if strings.ContainsAny(out.String(), "\x1b\x07") {
		t.Fatalf("--dry-run printed a raw control character from the repository: %q", out.String())
	}
}
