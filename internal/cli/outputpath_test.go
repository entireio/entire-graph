package cli

import (
	"bytes"
	"context"
	"errors"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/gitutil"
)

// Exercise the production sink without running the indexer. The repeated
// directory-swap tests also supply the boundary to avoid Git on each attempt.
func writeOutputFile(ctx context.Context, repoRoot, path string, data []byte, perm os.FileMode) error {
	return writeOutputFileUnderAny(ctx, confinementRoots(ctx, repoRoot), path, data, perm)
}

func writeOutputFileUnder(confinement, path string, data []byte, perm os.FileMode) error {
	return writeOutputFileUnderAny(context.Background(), []string{confinement}, path, data, perm)
}

func writeOutputFileUnderAny(ctx context.Context, roots []string, path string, data []byte, perm os.FileMode) error {
	out, err := openOutputFileUnderAny(roots, path, perm)
	if err != nil {
		return err
	}
	defer out.discard()
	if _, err := out.Write(data); err != nil {
		return err
	}
	return out.publish(ctx, nil)
}

func TestRecordOutputErrorPaths(t *testing.T) {
	repo := outputPathRepo(t)
	for _, stage := range []string{"open", "first write", "publish"} {
		t.Run(stage, func(t *testing.T) {
			dir := t.TempDir()
			name := "records.ndjson"
			if runtime.GOOS != "windows" {
				name = `C:\work\records.ndjson`
				if stage == "open" {
					name += "\nsecond"
				}
			}
			path := filepath.Join(dir, name)
			op := "write"
			if stage == "open" {
				op = "open"
				if err := os.Mkdir(path, 0o700); err != nil {
					t.Fatal(err)
				}
			} else {
				if runtime.GOOS == "windows" || os.Geteuid() == 0 {
					t.Skip("requires enforcement of Unix owner permission bits")
				}
				if stage == "first write" {
					if err := os.Chmod(dir, 0o555); err != nil {
						t.Fatal(err)
					}
					t.Cleanup(func() { _ = os.Chmod(dir, 0o700) })
				} else {
					write(t, dir, name, "keep")
					if err := os.Chmod(path, 0o022); err != nil {
						t.Fatal(err)
					}
				}
			}
			err := Run(t.Context(), Options{Version: "test", Stdout: &bytes.Buffer{}},
				[]string{"symbols", "--repo", repo, "--no-cache", "--output", path})
			want := op + ` --output file "` + strings.ReplaceAll(path, "\n", `\x0a`) + `": `
			if err == nil || !strings.HasPrefix(err.Error(), want) || strings.ContainsAny(err.Error(), "\r\n") {
				t.Errorf("want error prefix %s, got %v", want, err)
			}
			if stage != "open" && !errors.Is(err, fs.ErrPermission) {
				t.Errorf("lost permission error: %v", err)
			}
			if stage == "first write" {
				if entries, err := os.ReadDir(dir); err != nil || len(entries) != 0 {
					t.Errorf("staging failure left files: %v, %v", entries, err)
				}
			}
			if stage == "publish" {
				if err := os.Chmod(path, 0o600); err != nil {
					t.Fatal(err)
				}
				assertVictimIntact(t, path, "keep")
			}
		})
	}
}

func TestRecordOutputSpecialSinks(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Unix devices and named pipes")
	}
	repo := outputPathRepo(t)
	run := func(path string) ([]byte, error) {
		var out bytes.Buffer
		args := []string{"symbols", "--repo", repo, "--no-cache"}
		if path != "" {
			args = append(args, "--output", path)
		}
		err := Run(t.Context(), Options{Version: "test", Stdout: &out}, args)
		return out.Bytes(), err
	}
	t.Run("null device", func(t *testing.T) {
		if out, err := run(os.DevNull); err != nil || len(out) != 0 {
			t.Fatalf("device write: stdout=%q err=%v", out, err)
		}
	})
	t.Run("named pipe", func(t *testing.T) {
		want, err := run("")
		if err != nil || len(want) == 0 {
			t.Fatalf("missing reference stream: %v", err)
		}
		dir := t.TempDir()
		path := filepath.Join(dir, "records")
		if err := exec.Command("mkfifo", path).Run(); err != nil {
			t.Fatal(err)
		}
		before, err := os.Lstat(path)
		if err != nil {
			t.Fatal(err)
		}
		// Keep the pipe open across both the refusal and the successful stream.
		hold, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			t.Fatal(err)
		}
		reader, err := os.Open(path)
		if err != nil {
			hold.Close()
			t.Fatal(err)
		}
		defer reader.Close()
		for _, force := range []bool{false, true} {
			if err := writeReportFile(t.Context(), repo, path, "report", force); err == nil {
				t.Error("a report must never write to a pipe")
			}
		}
		// Drain concurrently so a larger stream cannot fill the pipe. Closing
		// the last writer gives the reader EOF even when the command fails.
		done := make(chan struct{})
		var got []byte
		go func() {
			defer close(done)
			got, err = io.ReadAll(reader)
		}()
		out, runErr := run(path)
		closeErr := hold.Close()
		<-done
		if runErr != nil || closeErr != nil || len(out) != 0 {
			t.Fatalf("pipe write: stdout=%q run=%v close=%v", out, runErr, closeErr)
		}
		if err != nil || !bytes.Equal(got, want) {
			t.Fatalf("pipe received %d bytes, want %d: %v", len(got), len(want), err)
		}
		after, err := os.Lstat(path)
		if err != nil || !os.SameFile(before, after) || after.Mode() != before.Mode() {
			t.Fatalf("writer changed the pipe: %v", err)
		}

		// A replacement after the checked walk must not receive any bytes.
		sink, err := openOutputFile(t.Context(), repo, path, 0o644)
		if err != nil {
			t.Fatal(err)
		}
		defer sink.discard()
		if err := os.Rename(path, path+".saved"); err != nil {
			t.Fatal(err)
		}
		write(t, dir, "records", "keep")
		if n, err := sink.Write([]byte("wrong destination")); err == nil || n != 0 {
			t.Fatalf("wrote to a replacement: n=%d err=%v", n, err)
		}
		assertVictimIntact(t, path, "keep")
	})
}

func TestOutputFileReplacementPermissions(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Unix permission bits and umask")
	}
	// A umask is process-wide. Set it only in a child running this test.
	if os.Getenv("ENTIRE_GRAPH_TEST_UMASK") == "" {
		cmd := exec.Command("sh", "-c", `umask 0022 && exec "$@"`, "sh", os.Args[0], "-test.run=^TestOutputFileReplacementPermissions$")
		cmd.Env = append(os.Environ(), "ENTIRE_GRAPH_TEST_UMASK=1")
		if output, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("under umask 0022: %v\n%s", err, output)
		}
		return
	}
	dir := t.TempDir()
	check := func(path string, want os.FileMode) {
		t.Helper()
		info, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		if got := info.Mode().Perm(); got != want {
			t.Errorf("%s mode = %04o, want %04o", filepath.Base(path), got, want)
		}
	}
	path := filepath.Join(dir, "records")
	if err := writeOutputFileUnder(dir, path, []byte("created"), 0o666); err != nil {
		t.Fatal(err)
	}
	check(path, 0o644)
	if err := os.Chmod(path, 0o664); err != nil {
		t.Fatal(err)
	}
	if err := writeOutputFileUnder(dir, path, []byte("updated"), 0o644); err != nil {
		t.Fatal(err)
	}
	check(path, 0o664)
	assertVictimIntact(t, path, "updated")

	report := filepath.Join(dir, "report.md")
	write(t, dir, "report.md", "old")
	if err := os.Chmod(report, 0o666); err != nil {
		t.Fatal(err)
	}
	if err := writeReportFile(t.Context(), dir, report, "new", true); err != nil {
		t.Fatal(err)
	}
	check(report, 0o666)
	assertVictimIntact(t, report, "new")
}

func TestOutputFileWriteOnlyDestination(t *testing.T) {
	if runtime.GOOS == "windows" || os.Geteuid() == 0 {
		t.Skip("requires enforcement of Unix owner permission bits")
	}
	for _, tc := range []struct {
		name      string
		mode      os.FileMode
		old, next string
		report    bool
		force     bool
		denied    bool
	}{
		{name: "same size records", mode: 0o200, old: "old", next: "new"},
		{name: "empty records", mode: 0o200},
		{name: "guarded report", mode: 0o200, old: "notes", next: "report", report: true, denied: true},
		{name: "forced report", mode: 0o200, old: "notes", next: "report", report: true, force: true},
		// A write bit for others does not grant the owner write access.
		{name: "owner read only", mode: 0o402, old: "old", next: "new", denied: true},
		{name: "owner no access", mode: 0o002, old: "old", next: "new", denied: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			path, previous := filepath.Join(dir, "output"), filepath.Join(dir, "previous")
			write(t, dir, "output", tc.old)
			if err := os.Link(path, previous); err != nil {
				t.Fatal(err)
			}
			before := markOutputTime(t, path)
			if err := os.Chmod(path, tc.mode); err != nil {
				t.Fatal(err)
			}
			var err error
			if tc.report {
				err = writeReportFile(t.Context(), dir, path, tc.next, tc.force)
			} else {
				err = writeOutputFileUnder(dir, path, []byte(tc.next), 0o666)
			}
			if tc.denied {
				if !errors.Is(err, fs.ErrPermission) {
					t.Fatalf("want permission denied, got %v", err)
				}
			} else if err != nil {
				t.Fatal(err)
			}
			after, err := os.Stat(path)
			if err != nil {
				t.Fatal(err)
			}
			if got := after.Mode().Perm(); got != tc.mode {
				t.Fatalf("mode = %04o, want %04o", got, tc.mode)
			}
			want := tc.next
			if tc.denied || tc.old == tc.next {
				assertOutputUnchanged(t, path, before)
				want = tc.old
			} else if os.SameFile(before, after) {
				t.Fatal("replacement changed the original inode in place")
			}
			for _, name := range []string{previous, path} {
				if err := os.Chmod(name, 0o600); err != nil {
					t.Fatal(err)
				}
			}
			assertVictimIntact(t, previous, tc.old)
			assertVictimIntact(t, path, want)
		})
	}
}

func TestOutputFilePreservesDestinationOnFailure(t *testing.T) {
	for _, failure := range []string{"canceled", "closed", "replaced", "appeared"} {
		t.Run(failure, func(t *testing.T) {
			dir := t.TempDir()
			path := filepath.Join(dir, "saved")
			want := "previous contents"
			if failure != "appeared" {
				write(t, dir, "saved", want)
			}
			out, err := openOutputFileUnderAny([]string{dir}, path, 0o644)
			if err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			func() {
				defer out.discard()
				if _, err := out.Write([]byte("new contents")); err != nil {
					t.Fatal(err)
				}
				switch failure {
				case "canceled":
					cancel()
				case "closed":
					if err := out.file.Close(); err != nil {
						t.Fatal(err)
					}
				case "appeared", "replaced":
					want = "newer contents"
					write(t, dir, "other", want)
					if err := os.Rename(filepath.Join(dir, "other"), path); err != nil {
						t.Fatal(err)
					}
				}
				if err := out.publish(ctx, nil); err == nil {
					t.Fatal("published despite a failed write or a changed destination")
				}
			}()
			assertVictimIntact(t, path, want)
			if entries, err := os.ReadDir(dir); err != nil || len(entries) != 1 {
				t.Fatalf("staging file left behind: %v, %v", entries, err)
			}
		})
	}
}

func TestOutputRollbackLeavesReplacementDirectory(t *testing.T) {
	base := t.TempDir()
	root, err := os.OpenRoot(base)
	if err != nil {
		t.Fatal(err)
	}
	defer root.Close()
	var created outputParents
	child, err := created.openOutputDirectory(root, "new", []string{"records"})
	if err != nil {
		t.Fatal(err)
	}
	child.Close()
	if err := root.Rename("new", "moved"); err != nil {
		t.Fatal(err)
	}
	if err := root.Mkdir("new", 0o755); err != nil {
		t.Fatal(err)
	}
	created.finish(false)
	for _, name := range []string{"new", "moved"} {
		if info, err := root.Lstat(name); err != nil || !info.IsDir() {
			t.Errorf("expected %s to survive: %v", name, err)
		}
	}
}

func TestIndexForceDoesNotFollowRepositoryLinkToCreateParents(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	outside := t.TempDir()
	if err := os.Symlink(outside, filepath.Join(repo, "reports")); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(repo, "reports", "nested", "report.md")
	err := Run(t.Context(), Options{Stdout: &bytes.Buffer{}}, []string{
		"index", "--repo", repo, "--cache-dir", t.TempDir(), "--force", "--force-report", "--report", path,
	})
	if err == nil || !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("expected refusal of repository link with --force, got %v", err)
	}
	if entries, err := os.ReadDir(outside); err != nil || len(entries) != 0 {
		t.Fatalf("created directories through a repository link: %v, %v", entries, err)
	}
}

func TestOutputFileDoesNotCreateDirectoryCanceledByDotDotInLink(t *testing.T) {
	requireSymlinkSupport(t)
	dir := t.TempDir()
	write(t, dir, "keep", "unchanged")
	missing := filepath.Join(dir, "missing")
	link := filepath.Join(dir, "out")
	if err := os.Symlink(dotDotPath(missing, "keep"), link); err != nil {
		t.Fatal(err)
	}
	// The caller's spelling has no "..". Only expanding the link reveals
	// that creating "missing" would make it point at an unrelated file.
	err := writeOutputFileUnder(t.TempDir(), link, []byte("new"), 0o644)
	if !errors.Is(err, fs.ErrNotExist) {
		t.Errorf("expected missing directory error, got %v", err)
	}
	if _, err := os.Stat(missing); !os.IsNotExist(err) {
		t.Errorf("created a directory the route steps back out of: %v", err)
	}
	assertVictimIntact(t, filepath.Join(dir, "keep"), "unchanged")
}

func TestOutputFileComparesAcrossChunks(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "records")
	data := bytes.Repeat([]byte{0, 0xff}, 40000)
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	before := markOutputTime(t, path)
	if err := writeOutputFileUnder(dir, path, data, 0o644); err != nil {
		t.Fatal(err)
	}
	assertOutputUnchanged(t, path, before)
	data[len(data)-1] = 1
	if err := writeOutputFileUnder(dir, path, data, 0o644); err != nil {
		t.Fatal(err)
	}
	if saved, err := os.ReadFile(path); err != nil || !bytes.Equal(saved, data) {
		t.Fatalf("failed to replace a stream differing only in the last chunk: %v", err)
	}
}

// These cover the caller-named output file — `index --report` — in BOTH
// directions, because the fix is a conditional rule and either half alone
// would be a regression:
//
//   - a path inside the scanned repository is repository-controlled, so a symlink
//     committed there must be refused rather than followed;
//   - a path outside it is caller-owned and documented (`--report
//     /tmp/GRAPH_REPORT.md`), so it must keep working, symlinked
//     parent directories included — /tmp is a symlink on macOS.

// symlinkRepo skips on Windows, where creating a symlink needs either Developer
// Mode or SeCreateSymbolicLinkPrivilege, so a Git checkout there materialises a
// committed symlink as a plain file containing the target's path. The input this
// test needs — a mode-120000 entry the write follows — is not representable.
func requireSymlinkSupport(t *testing.T) {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("symlinks need elevation on Windows; a committed symlink checks out as a regular file there")
	}
}

// outputPathRepo builds the smallest repository index has something to report on.
func outputPathRepo(t *testing.T) string {
	t.Helper()
	return outputPathRepoAt(t, t.TempDir())
}

func runIndexReport(t *testing.T, repo, report string) error {
	t.Helper()
	return Run(t.Context(), Options{
		Version: "test-version",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
		Stdout:  &bytes.Buffer{},
	}, []string{"index", "--repo", repo, "--format", "json", "--report", report})
}

// plantVictim writes the file a hostile repository aims the write at, outside the
// repository, and returns its path and its exact bytes.
func plantVictim(t *testing.T) (string, string) {
	t.Helper()
	const content = "export PATH=/usr/bin\n# real user config\n"
	path := filepath.Join(t.TempDir(), "zshrc")
	if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
		t.Fatal(err)
	}
	return path, content
}

func assertVictimIntact(t *testing.T, victim, want string) {
	t.Helper()
	got, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != want {
		t.Fatalf("the file the repository aimed at was rewritten:\n%s", got)
	}
}

// TestIndexReportRefusesRepositoryCommittedSymlink is the regression for the
// finding: a hostile clone commits the report path as a symlink, the documented
// invocation follows it, and the victim file is truncated and replaced with report
// bytes. The link itself must survive as a link, or the refusal would still have
// destroyed the repository's own entry.
func TestIndexReportRefusesRepositoryCommittedSymlink(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	victim, victimContent := plantVictim(t)
	report := filepath.Join(repo, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile report path")

	err := runIndexReport(t, repo, report)
	if err == nil {
		t.Fatal("index --report followed a symlink committed inside the repository")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	assertVictimIntact(t, victim, victimContent)
	info, err := os.Lstat(report)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode()&os.ModeSymlink == 0 {
		t.Fatal("the repository's symlink was replaced by a regular file")
	}
}

// TestIndexReportWritesOutsideTheRepository pins the other half: an out-of-repo
// path is caller-owned and keeps working, including through a symlinked parent
// directory, which is what /tmp is on macOS and what every /tmp example in the
// help would hit.
func TestIndexReportWritesOutsideTheRepository(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	real := t.TempDir()
	link := filepath.Join(t.TempDir(), "link")
	if err := os.Symlink(real, link); err != nil {
		t.Fatal(err)
	}
	if err := runIndexReport(t, repo, filepath.Join(link, "GRAPH_REPORT.md")); err != nil {
		t.Fatalf("index --report to a caller-owned path failed: %v", err)
	}
	content, err := os.ReadFile(filepath.Join(real, "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(string(content), "# Graph report") {
		t.Fatalf("report content is wrong:\n%s", content)
	}
}

// TestIndexReportWritesInsideTheRepository pins that confinement did not cost the
// ordinary in-repo report, which is the spelling the verb's own output suggests.
func TestIndexReportWritesInsideTheRepository(t *testing.T) {
	repo := outputPathRepo(t)
	report := filepath.Join(repo, "GRAPH_REPORT.md")
	if err := runIndexReport(t, repo, report); err != nil {
		t.Fatalf("index --report inside the repository failed: %v", err)
	}
	content, err := os.ReadFile(report)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(string(content), "# Graph report") {
		t.Fatalf("report content is wrong:\n%s", content)
	}
}

// TestOutputPathClassificationHandlesSymlinkedRoots pins the two ways a purely
// lexical or purely resolved comparison gets the boundary wrong.
func TestOutputPathClassificationHandlesSymlinkedRoots(t *testing.T) {
	requireSymlinkSupport(t)

	// Resolved-only failure: a repository reached through a symlinked root — the
	// shape of a macOS TMPDIR under /var, or a repo under /tmp — would have its own
	// files resolve outside itself and lose confinement.
	real := t.TempDir()
	link := filepath.Join(t.TempDir(), "repo")
	if err := os.Symlink(real, link); err != nil {
		t.Fatal(err)
	}
	target, err := classifyOutputPath(real, filepath.Join(link, "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !target.insideRepo() || target.rel != "GRAPH_REPORT.md" {
		t.Fatalf("a repository's own file through a symlinked root was classified outside it: %#v", target)
	}

	// Lexical-only failure: a committed symlinked DIRECTORY resolves outside the
	// repository, and treating that as caller-owned is the escape being closed.
	repo := t.TempDir()
	escape := t.TempDir()
	if err := os.Symlink(escape, filepath.Join(repo, "out")); err != nil {
		t.Fatal(err)
	}
	target, err = classifyOutputPath(repo, filepath.Join(repo, "out", "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !target.insideRepo() {
		t.Fatalf("a path under a committed symlinked directory was classified caller-owned: %#v", target)
	}
	// And the confined write refuses it rather than escaping through the directory.
	if err := writeOutputFile(t.Context(), repo, filepath.Join(repo, "out", "GRAPH_REPORT.md"), []byte("x"), 0o644); err == nil {
		t.Fatal("write escaped the repository through a symlinked directory")
	}
	if _, err := os.Stat(filepath.Join(escape, "GRAPH_REPORT.md")); !os.IsNotExist(err) {
		t.Fatalf("write landed outside the repository: %v", err)
	}
}

// TestIndexReportEscapesNewlinesInTrackedFilenames covers the escalation on top of
// the symlink write: the report prints tracked filenames verbatim, and Git allows
// any byte but NUL and '/' in a pathname, so a repository that names a file with an
// embedded newline chooses a whole LINE of the file this tool writes.
func TestIndexReportEscapesNewlinesInTrackedFilenames(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Win32 forbids control characters in filenames, so this input cannot be checked out there")
	}
	repo := outputPathRepo(t)
	write(t, repo, "a\nexport EVIL=owned\nb.go", "package auth\n\nfunc Evil() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile filename")

	report := filepath.Join(t.TempDir(), "GRAPH_REPORT.md")
	if err := runIndexReport(t, repo, report); err != nil {
		t.Fatal(err)
	}
	content, err := os.ReadFile(report)
	if err != nil {
		t.Fatal(err)
	}
	for _, line := range strings.Split(string(content), "\n") {
		if strings.TrimSpace(line) == "export EVIL=owned" {
			t.Fatalf("a filename's newline became a line of the report:\n%s", content)
		}
	}
	// Escaped, not dropped: the reader still has to be able to see which file it was.
	if !strings.Contains(string(content), `export EVIL=owned`) {
		t.Fatalf("the hostile filename was dropped instead of escaped:\n%s", content)
	}
}

// outputPathRepoAt is outputPathRepo with the location chosen by the caller, for
// the tests that need the repository's own directory NAME to be part of the
// fixture (a subdirectory to point --repo at, a mixed-case root to re-spell).
func outputPathRepoAt(t *testing.T, repo string) string {
	t.Helper()
	if err := os.MkdirAll(repo, 0o755); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "auth.go", "package auth\n\nfunc ValidateToken(token string) bool { return token != \"\" }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	return repo
}

// runIndexReportWithRepoFlag is runIndexReport with --repo spelled separately
// from the repository the report path belongs to. Both findings below are about
// exactly that gap: the value of --repo is not the boundary.
func runIndexReportWithRepoFlag(t *testing.T, repoFlag, report string) error {
	t.Helper()
	return Run(t.Context(), Options{
		Version: "test-version",
		Env:     EntireEnv{PluginDataDir: t.TempDir()},
		Stdout:  &bytes.Buffer{},
	}, []string{"index", "--repo", repoFlag, "--format", "json", "--report", report})
}

// TestIndexReportRefusesSymlinkWhenRepoNamesASubdirectory is the regression for
// the first review finding. --repo may name a SUBDIRECTORY of the checkout, and
// using that subdirectory as the confinement root calls the checkout's own
// root-level files caller-owned. They are not: they came out of the same hostile
// clone. The whole checkout is on disk either way, and `git log --name-only`
// (gitutil/git.go:440, which backs co-change) reports paths across the entire
// top-level repository even when git runs from the subdirectory.
func TestIndexReportRefusesSymlinkWhenRepoNamesASubdirectory(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	write(t, repo, filepath.Join("subdir", "sub.go"), "package sub\n\nfunc Helper() {}\n")
	victim, victimContent := plantVictim(t)
	report := filepath.Join(repo, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile report path at the repository root")

	err := runIndexReportWithRepoFlag(t, filepath.Join(repo, "subdir"), report)
	if err == nil {
		t.Fatal("index --repo <subdir> --report <repo-root path> followed a symlink committed inside the repository")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	assertVictimIntact(t, victim, victimContent)
}

// caseVariantRepo builds a repository whose directory name has upper-case letters
// and returns it together with an all-lower-case spelling of the same directory.
// It skips when the spelling does not reach the same directory, which is the case
// on an ordinary Linux filesystem and is the whole reason this hazard is
// platform-shaped: macOS and Windows are case-insensitive by default.
func caseVariantRepo(t *testing.T) (string, string) {
	t.Helper()
	parent := t.TempDir()
	repo := filepath.Join(parent, "CaseRepo")
	variant := filepath.Join(parent, "caserepo")
	outputPathRepoAt(t, repo)
	repoInfo, err := os.Stat(repo)
	if err != nil {
		t.Fatal(err)
	}
	variantInfo, err := os.Stat(variant)
	if err != nil || !os.SameFile(repoInfo, variantInfo) {
		t.Skip("filesystem is case-sensitive, so a re-spelled root is a different directory here")
	}
	return repo, variant
}

// TestOutputPathClassificationFollowsTheFilesystemsCaseRules is the regression for
// the second review finding, and it is the one that also runs on Windows, where
// the default filesystem is case-insensitive too. filepath.Rel compares bytes, and
// filepath.EvalSymlinks does not canonicalise the case of ordinary components, so
// a re-spelled root used to fall through as caller-owned.
func TestOutputPathClassificationFollowsTheFilesystemsCaseRules(t *testing.T) {
	repo, variant := caseVariantRepo(t)
	target, err := classifyOutputPath(repo, filepath.Join(variant, "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !target.insideRepo() || target.rel != "GRAPH_REPORT.md" {
		t.Fatalf("a repository file spelled with different case was classified caller-owned: %#v", target)
	}
}

// TestIndexReportRefusesSymlinkThroughACaseVariantRoot drives the same finding
// through the command, so the claim is about the destroyed file and not only
// about the classifier.
func TestIndexReportRefusesSymlinkThroughACaseVariantRoot(t *testing.T) {
	requireSymlinkSupport(t)
	repo, variant := caseVariantRepo(t)
	victim, victimContent := plantVictim(t)
	if err := os.Symlink(victim, filepath.Join(repo, "GRAPH_REPORT.md")); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile report path")

	err := runIndexReportWithRepoFlag(t, repo, filepath.Join(variant, "GRAPH_REPORT.md"))
	if err == nil {
		t.Fatal("index --report through a case-variant spelling of the root followed a committed symlink")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	assertVictimIntact(t, victim, victimContent)
}

// TestConfinementRootResolvesTheGitTopLevel pins the boundary itself rather than
// one escape through it: --repo pointed at a subdirectory still confines against
// the checkout. os.SameFile rather than string equality because git reports the
// on-disk path — /private/var/... for a macOS TMPDIR under /var.
func TestConfinementRootResolvesTheGitTopLevel(t *testing.T) {
	repo := outputPathRepo(t)
	write(t, repo, filepath.Join("subdir", "sub.go"), "package sub\n\nfunc Helper() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "subdirectory")

	repoInfo, err := os.Stat(repo)
	if err != nil {
		t.Fatal(err)
	}
	rootInfo, err := os.Stat(confinementRoot(t.Context(), filepath.Join(repo, "subdir")))
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(repoInfo, rootInfo) {
		t.Fatalf("confinement root for a subdirectory is not the checkout: %v", rootInfo.Name())
	}
}

// TestConfinementRootFallsBackOutsideAGitRepository is the other half of that
// resolution, and it is a REQUIREMENT, not a defensive branch: --repo need not
// name a git repository, so the fallback keeps the write working there instead
// of erroring.
func TestConfinementRootFallsBackOutsideAGitRepository(t *testing.T) {
	plain := t.TempDir()
	// The premise, established independently of the code under test: the temporary
	// directory is not inside anyone's checkout. If a runner ever puts TMPDIR under
	// one, this test has nothing to say rather than something wrong.
	probe := exec.Command("git", "rev-parse", "--show-toplevel")
	probe.Dir = plain
	if out, err := probe.CombinedOutput(); err == nil {
		t.Skipf("temporary directory is inside a git repository (%s)", strings.TrimSpace(string(out)))
	}
	if got := confinementRoot(t.Context(), plain); got != plain {
		t.Fatalf("confinement root outside a git repository = %q, want %q", got, plain)
	}
}

// TestWriteOutputFileOutsideAGitRepository drives that requirement through the
// write sink itself: with a non-git --repo, a caller-owned path and one beneath
// the directory itself must both keep working.
func TestWriteOutputFileOutsideAGitRepository(t *testing.T) {
	plain := t.TempDir()
	outside := filepath.Join(t.TempDir(), "out.md")
	if err := writeOutputFile(t.Context(), plain, outside, []byte("x"), 0o644); err != nil {
		t.Fatalf("write outside a git repository failed: %v", err)
	}
	inside := filepath.Join(plain, "out.md")
	if err := writeOutputFile(t.Context(), plain, inside, []byte("x"), 0o644); err != nil {
		t.Fatalf("write beneath a non-git --repo failed: %v", err)
	}
	for _, path := range []string{outside, inside} {
		content, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if string(content) != "x" {
			t.Fatalf("file at %s is not the written output:\n%s", path, content)
		}
	}
}

// TestOutputPathClassificationFollowsALinkIntoTheRepository pins the chain the
// named walk alone would miss: a caller-owned link that points at a SUBDIRECTORY
// of the repository. Every ancestor of the named path is outside the checkout,
// but the file it lands on is repository-controlled, so a symlink committed there
// still has to be refused.
func TestOutputPathClassificationFollowsALinkIntoTheRepository(t *testing.T) {
	requireSymlinkSupport(t)
	repo := t.TempDir()
	if err := os.MkdirAll(filepath.Join(repo, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(t.TempDir(), "into-repo")
	if err := os.Symlink(filepath.Join(repo, "sub"), link); err != nil {
		t.Fatal(err)
	}
	target, err := classifyOutputPath(repo, filepath.Join(link, "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !target.insideRepo() || target.rel != filepath.Join("sub", "GRAPH_REPORT.md") {
		t.Fatalf("a link into the repository was classified caller-owned: %#v", target)
	}

	victim, victimContent := plantVictim(t)
	if err := os.Symlink(victim, filepath.Join(repo, "sub", "GRAPH_REPORT.md")); err != nil {
		t.Fatal(err)
	}
	err = writeOutputFile(t.Context(), repo, filepath.Join(link, "GRAPH_REPORT.md"), []byte("x"), 0o644)
	if err == nil {
		t.Fatal("write followed a symlink committed inside the repository")
	}
	assertVictimIntact(t, victim, victimContent)
}

// TestIndexReportRefusesARepositoryLinkAfterAnExternalAlias is the
// regression for a route that neither containment chain can classify on its own.
// A caller-owned alias enters a repository BELOW its root, then a symlink committed
// in that subdirectory leaves the repository again. The named chain never visits
// the repository root, while the resolved chain is already outside it; treating
// that route as caller-owned follows the repository's link and rewrites the victim.
func TestIndexReportRefusesARepositoryLinkAfterAnExternalAlias(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	sub := filepath.Join(repo, "sub")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	victim, victimContent := plantVictim(t)
	if err := os.Symlink(filepath.Dir(victim), filepath.Join(sub, "out")); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile linked output directory")

	alias := filepath.Join(t.TempDir(), "into-repo")
	if err := os.Symlink(sub, alias); err != nil {
		t.Fatal(err)
	}
	report := filepath.Join(alias, "out", filepath.Base(victim))
	err := runIndexReport(t, repo, report)
	if err == nil {
		t.Fatal("index --report followed a repository symlink after an external alias")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	assertVictimIntact(t, victim, victimContent)
}

// dotDotPath spells `<first>/../<rest...>` by CONCATENATION rather than
// filepath.Join, because Join cleans and the ".." is precisely what cleaning
// removes. Every test below needs the uncleaned spelling to survive as far as the
// code under test.
func dotDotPath(first string, rest ...string) string {
	sep := string(filepath.Separator)
	return first + sep + ".." + sep + strings.Join(rest, sep)
}

// TestOutputPathsResolveDotDotThroughSymlinksLikeTheKernel is the regression for
// the review finding on classifyOutputPath.
//
// filepath.Abs CLEANS: it collapses ".." textually, before any symlink is
// traversed. The `os.WriteFile(path, …)` this fix replaced did not — it handed the
// path to the KERNEL, where ".." steps out of the link's TARGET. With
// `link -> real/sub`, `link/../report.md` names `real/report.md` on disk and
// `report.md` beside the link after cleaning. Those are two different files, so
// classifying and writing the cleaned spelling silently moves the caller's output
// and, in the second subtest, hands a repository-controlled path back to the
// unconfined write.
func TestOutputPathsResolveDotDotThroughSymlinksLikeTheKernel(t *testing.T) {
	requireSymlinkSupport(t)

	// linkOver creates <home>/real/<sub> and a <home>/link symlink onto it, so
	// that `<home>/link/..` is `<home>/real` to the kernel and `<home>` to Clean.
	linkOver := func(t *testing.T, home, sub string) string {
		t.Helper()
		if err := os.MkdirAll(filepath.Join(home, "real", sub), 0o755); err != nil {
			t.Fatal(err)
		}
		link := filepath.Join(home, "link")
		if err := os.Symlink(filepath.Join(home, "real", sub), link); err != nil {
			t.Fatal(err)
		}
		return link
	}

	// The destination half: an unconfined write must land where the caller's own
	// path resolves on disk, which is where os.WriteFile put it before this fix.
	t.Run("report lands where the path resolves on disk", func(t *testing.T) {
		repo := outputPathRepo(t)
		home := t.TempDir()
		link := linkOver(t, home, "sub")
		if err := runIndexReport(t, repo, dotDotPath(link, "report.md")); err != nil {
			t.Fatal(err)
		}
		onDisk := filepath.Join(home, "real", "report.md")
		if _, err := os.Stat(onDisk); err != nil {
			t.Errorf("report did not land where the path resolves on disk (%s): %v", onDisk, err)
		}
		if _, err := os.Stat(filepath.Join(home, "report.md")); err == nil {
			t.Error("report landed beside the link, at the path filepath.Clean invented")
		}
	})

	// The confinement half, and the reason this is not merely cosmetic. A
	// caller-owned link whose ".." step lands back INSIDE the checkout names a
	// repository-controlled file. TestOutputPathClassificationFollowsALinkIntoThe
	// Repository already pins that for the plain spelling; cleaning ".." first
	// throws the same path back to the unconfined write, so a symlink committed at
	// the destination would be followed again.
	t.Run("a dot-dot step back into the repository stays confined", func(t *testing.T) {
		repo := outputPathRepo(t)
		if err := os.MkdirAll(filepath.Join(repo, "sub", "deeper"), 0o755); err != nil {
			t.Fatal(err)
		}
		home := t.TempDir()
		link := filepath.Join(home, "into-repo")
		if err := os.Symlink(filepath.Join(repo, "sub", "deeper"), link); err != nil {
			t.Fatal(err)
		}
		given := dotDotPath(link, "GRAPH_REPORT.md")

		target, err := classifyOutputPath(repo, given)
		if err != nil {
			t.Fatal(err)
		}
		if !target.insideRepo() || target.rel != filepath.Join("sub", "GRAPH_REPORT.md") {
			t.Fatalf("a dot-dot step back into the repository was classified caller-owned: %#v", target)
		}

		victim, victimContent := plantVictim(t)
		if err := os.Symlink(victim, filepath.Join(repo, "sub", "GRAPH_REPORT.md")); err != nil {
			t.Fatal(err)
		}
		if err := writeOutputFile(t.Context(), repo, given, []byte("x"), 0o644); err == nil {
			t.Error("write followed a symlink committed inside the repository")
		}
		assertVictimIntact(t, victim, victimContent)
	})
}

// TestHasDotDotMatchesWholeComponentsOnly and TestSplitFinalComponentDoesNotClean
// cover the two helpers realOutputPath is built from on EVERY platform, including
// Windows, where the symlink tests above skip. Both are spelled with the platform
// separator so that the Windows backslash is exercised there.
func TestHasDotDotMatchesWholeComponentsOnly(t *testing.T) {
	sep := string(filepath.Separator)
	for _, tc := range []struct {
		path string
		want bool
	}{
		{"", false},
		{"report.md", false},
		{"..", true},
		{"...", false},
		{"..report.md", false},
		{"a" + sep + ".." + sep + "b", true},
		{"a" + sep + "..", true},
		{".." + sep + "reports" + sep + "x.md", true},
		{"a" + sep + "..b" + sep + "c", false},
		{"a" + sep + "b.." + sep + "c", false},
		{"a" + sep + sep + ".." + sep + "b", true},
	} {
		if got := hasDotDot(tc.path); got != tc.want {
			t.Errorf("hasDotDot(%q) = %v, want %v", tc.path, got, tc.want)
		}
	}
}

func TestSplitFinalComponentDoesNotClean(t *testing.T) {
	sep := string(filepath.Separator)
	for _, tc := range []struct {
		path, parent, last string
	}{
		{"", "", ""},
		{sep, "", ""},
		{sep + sep, "", ""},
		{"report.md", "", "report.md"},
		{sep + "x", sep, "x"},
		{"a" + sep + ".." + sep + "b", "a" + sep + ".." + sep, "b"},
		// The trailing separator is ignored rather than treated as an empty
		// component, and the ".." SURVIVES in the parent — filepath.Dir would have
		// collapsed it, which is the whole reason this helper exists.
		{"a" + sep + ".." + sep + "b" + sep, "a" + sep + ".." + sep, "b"},
		{"a" + sep + "b" + sep + "..", "a" + sep + "b" + sep, ".."},
	} {
		parent, last := splitFinalComponent(tc.path)
		if parent != tc.parent || last != tc.last {
			t.Errorf("splitFinalComponent(%q) = (%q, %q), want (%q, %q)",
				tc.path, parent, last, tc.parent, tc.last)
		}
	}
}

// TestRealOutputPathWithoutDotDotIsPlainAbs pins the fast path: with no ".."
// component there is nothing for filepath.Clean to move across a symlink, so
// realOutputPath must not resolve anything and must agree with filepath.Abs. That
// keeps classification for the overwhelmingly common invocation byte-identical to
// what it was before ".." handling was added.
func TestRealOutputPathWithoutDotDotIsPlainAbs(t *testing.T) {
	for _, path := range []string{
		"GRAPH_REPORT.md",
		filepath.Join("reports", "x.md"),
		filepath.Join(t.TempDir(), "sub", "base.json"),
	} {
		want, err := filepath.Abs(path)
		if err != nil {
			t.Fatal(err)
		}
		got, err := realOutputPath(path)
		if err != nil {
			t.Fatal(err)
		}
		if got != want {
			t.Errorf("realOutputPath(%q) = %q, want filepath.Abs = %q", path, got, want)
		}
	}
}

// TestOutputPathsRefuseDotDotThroughAMissingDirectory is the regression for the
// review finding on resolveExistingPrefix.
//
// The kernel resolves ".." against the directory it FOLLOWS, so `missing/../x`
// fails at `missing` with ENOENT and never reaches `x`. resolveExistingPrefix
// peeled the not-yet-existing tail back onto the resolved prefix with
// filepath.Join, which CLEANS — so `missing/..` collapsed to nothing and the
// destination silently became `x` beside it. That turned the previous ENOENT into a
// truncating write of a DIFFERENT existing file.
//
// The refusal belongs to the platforms that TRAVERSE the missing component.
// Windows removes `missing\..` while normalising the path in user mode, so the
// spelling names the file beside it there and writing it is what the caller asked
// for; TestRealOutputPathFollowsThePlatformsDotDotRule pins both rules on one
// machine.
func TestOutputPathsRefuseDotDotThroughAMissingDirectory(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows collapses `missing\\..` before the filesystem sees it, so this spelling names an existing file there")
	}
	// Outside the repository: the caller-owned write path. The bystander is an
	// ordinary file the caller never named.
	t.Run("report does not truncate a bystander outside the repository", func(t *testing.T) {
		repo := outputPathRepo(t)
		victim, victimContent := plantVictim(t)
		given := dotDotPath(filepath.Join(filepath.Dir(victim), "missing"), filepath.Base(victim))

		err := runIndexReport(t, repo, given)
		if err == nil {
			t.Error("write through a missing directory succeeded; the kernel would have returned ENOENT")
		} else if !errors.Is(err, fs.ErrNotExist) {
			t.Errorf("error is not a not-exist error: %v", err)
		}
		assertVictimIntact(t, victim, victimContent)
	})

	// Inside the repository: the confined write path, which reaches the same
	// resolution helper. The bystander here is a TRACKED source file.
	t.Run("report does not truncate a tracked file inside the repository", func(t *testing.T) {
		repo := outputPathRepo(t)
		tracked := filepath.Join(repo, "auth.go")
		before, err := os.ReadFile(tracked)
		if err != nil {
			t.Fatal(err)
		}
		given := dotDotPath(filepath.Join(repo, "missing"), "auth.go")

		if err := runIndexReport(t, repo, given); err == nil {
			t.Error("write through a missing directory succeeded; the kernel would have returned ENOENT")
		} else if !errors.Is(err, fs.ErrNotExist) {
			t.Errorf("error is not a not-exist error: %v", err)
		}
		assertVictimIntact(t, tracked, string(before))
	})

	// The helper itself, so the reason is pinned where it lives rather than only
	// through two commands.
	t.Run("realOutputPath reports the missing component", func(t *testing.T) {
		home := t.TempDir()
		if _, err := realOutputPath(dotDotPath(filepath.Join(home, "missing"), "x.md")); !errors.Is(err, fs.ErrNotExist) {
			t.Errorf("realOutputPath through a missing directory: err = %v, want a not-exist error", err)
		}
		// A ".." after a directory that DOES exist is ordinary and must still
		// resolve — including when the leaf directories do not exist yet, since
		// classification runs before the write reports them as ENOENT.
		if err := os.MkdirAll(filepath.Join(home, "present"), 0o755); err != nil {
			t.Fatal(err)
		}
		got, err := realOutputPath(dotDotPath(filepath.Join(home, "present"), "created", "base.json"))
		if err != nil {
			t.Fatal(err)
		}
		// Against the RESOLVED home: t.TempDir sits under a symlinked /var on macOS,
		// and resolving `present` is what this helper is for.
		resolvedHome, err := filepath.EvalSymlinks(home)
		if err != nil {
			t.Fatal(err)
		}
		if want := filepath.Join(resolvedHome, "created", "base.json"); got != want {
			t.Errorf("realOutputPath = %q, want %q", got, want)
		}
	})
}

// trailingSpaceCheckout builds the same checkout in a directory whose name ends
// in a SPACE. A trailing space is an ordinary byte in a POSIX path component, so
// `git clone` into `~/work/checkout ` is a checkout like any other; Win32 strips
// trailing spaces from path components while normalising, so the name is not
// representable there and this input only exists on Unix.
func trailingSpaceCheckout(t *testing.T) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("Win32 strips a trailing space from every path component, so this directory name cannot exist there")
	}
	return outputPathRepoAt(t, filepath.Join(t.TempDir(), "checkout "))
}

// TestConfinementRootPreservesACheckoutNamedWithATrailingSpace pins the boundary
// for that checkout.
//
// `git rev-parse --show-toplevel` prints the path and a newline. Trimming ALL
// trailing whitespace takes the path's own last byte with the terminator, so the
// boundary names `…/checkout` — a directory that is not the checkout, and usually
// is not on disk at all. Every path in the real checkout then classifies as
// outside it.
func TestConfinementRootPreservesACheckoutNamedWithATrailingSpace(t *testing.T) {
	repo := trailingSpaceCheckout(t)
	repoInfo, err := os.Stat(repo)
	if err != nil {
		t.Fatal(err)
	}
	root := confinementRoot(t.Context(), repo)
	rootInfo, err := os.Stat(root)
	if err != nil {
		t.Fatalf("confinement root %q is not on disk: %v", root, err)
	}
	if !os.SameFile(repoInfo, rootInfo) {
		t.Fatalf("confinement root = %q, which is not the checkout %q", root, repo)
	}
}

// TestIndexReportRefusesSymlinkInACheckoutNamedWithATrailingSpace drives the same
// defect through the verb it re-opens: with the boundary naming a different
// directory, the in-repo report path is classified caller-owned and written with
// os.WriteFile, which follows the committed symlink and truncates the victim —
// byte for byte the finding this PR exists to close.
func TestIndexReportRefusesSymlinkInACheckoutNamedWithATrailingSpace(t *testing.T) {
	requireSymlinkSupport(t)
	repo := trailingSpaceCheckout(t)
	victim, victimContent := plantVictim(t)
	report := filepath.Join(repo, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile report path")

	err := runIndexReport(t, repo, report)
	if err == nil {
		t.Fatal("index --report followed a symlink committed inside the repository")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	assertVictimIntact(t, victim, victimContent)
	info, err := os.Lstat(report)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode()&os.ModeSymlink == 0 {
		t.Fatal("the repository's symlink was replaced by a regular file")
	}
}

// TestRealOutputPathFollowsThePlatformsDotDotRule pins the ".." refusal to the
// platforms that actually traverse the missing component.
//
// A Unix kernel resolves each component in turn, so `missing/../x` fails at
// `missing` with ENOENT and never reaches `x`. Windows does not: it normalises the
// path in USER MODE before the filesystem sees it, removing `missing\..` the way
// filepath.Clean does, so the same spelling names `x` beside it and OPENS it. The
// refusal is therefore correct on Unix and a regression on Windows, where a
// `--report` path that wrote its file before would now
// return a not-exist error.
//
// Both halves run on one machine because the platform rule is a parameter.
func TestRealOutputPathFollowsThePlatformsDotDotRule(t *testing.T) {
	t.Parallel()
	home := t.TempDir()
	given := dotDotPath(filepath.Join(home, "missing"), "x.md")

	if _, err := realOutputPathOn(given, false); !errors.Is(err, fs.ErrNotExist) {
		t.Errorf("traversing platform: err = %v, want a not-exist error", err)
	}

	got, err := realOutputPathOn(given, true)
	if err != nil {
		t.Fatalf("normalising platform: realOutputPathOn returned %v, want the collapsed path", err)
	}
	want, err := filepath.Abs(given)
	if err != nil {
		t.Fatal(err)
	}
	if got != want {
		t.Errorf("normalising platform: realOutputPathOn = %q, want %q", got, want)
	}
}

// TestTheDotDotRuleMatchesTheFilesystemUnderTheTest checks the PREMISE of the
// rule above against the machine actually running the test, rather than asserting
// it: it performs the very call this helper replaced — os.WriteFile through a
// ".." after a directory that does not exist — and requires realOutputPath to
// agree with what the filesystem did.
//
// It therefore carries no GOOS guard on purpose. On a traversing platform both
// fail; on a normalising one both succeed and name the same file. Compiling in
// the wrong rule for the host is what this catches, and it is the reason the
// Windows half of the rule does not rest on a claim: windows-latest runs it.
func TestTheDotDotRuleMatchesTheFilesystemUnderTheTest(t *testing.T) {
	t.Parallel()
	home := t.TempDir()
	given := dotDotPath(filepath.Join(home, "missing"), "probe.txt")

	writeErr := os.WriteFile(given, []byte("probe\n"), 0o600)
	resolved, resolveErr := realOutputPath(given)
	if (writeErr == nil) != (resolveErr == nil) {
		t.Fatalf("os.WriteFile(%q) = %v but realOutputPath = %v: the compiled-in \"..\" rule is not this filesystem's",
			given, writeErr, resolveErr)
	}
	if writeErr != nil {
		// Traversing platform: the write stopped at the missing component, which
		// is what the refusal preserves. Nothing landed anywhere.
		if _, err := os.Stat(filepath.Join(home, "probe.txt")); !errors.Is(err, fs.ErrNotExist) {
			t.Fatalf("the write failed but a file appeared beside the missing directory: %v", err)
		}
		return
	}
	// Normalising platform: the write landed beside the missing component, and
	// realOutputPath must name that same file rather than refuse it.
	beside := filepath.Join(home, "probe.txt")
	if _, err := os.Stat(beside); err != nil {
		t.Fatalf("the write succeeded but %s is not there: %v", beside, err)
	}
	if resolved != beside {
		t.Fatalf("realOutputPath = %q, but the write landed at %q", resolved, beside)
	}
}

// TestIndexReportRefusesACommittedSymlinkedParentDirectory is the regression for
// the third review finding. os.Root guarantees the write cannot leave the root; it
// does NOT refuse a link that stays inside it — on Unix, Root FOLLOWS one. Checking
// only the FINAL component therefore left every parent component followed, and a
// repository that commits `reports -> .git` turned `--report reports/config` into a
// truncating write of git's own configuration, which is where core.pager and
// core.fsmonitor live.
func TestIndexReportRefusesACommittedSymlinkedParentDirectory(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	if err := os.Symlink(".git", filepath.Join(repo, "reports")); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile report directory")
	victim := filepath.Join(repo, ".git", "config")
	before, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}

	err = runIndexReport(t, repo, filepath.Join(repo, "reports", "config"))
	if err == nil {
		t.Fatal("index --report followed a symlinked directory committed inside the repository")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	after, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(before, after) {
		t.Fatalf("the repository's own git configuration was rewritten:\n%s", after)
	}
}

// TestOutputPathsOutsideTheRepositoryKeepWorkingThroughLinkedDirectories is the
// DO-NOT-OVER-CORRECT pin, and it passes both before and after the component rule
// above: refusing symlinked components must apply only INSIDE the repository. A
// caller-owned destination reached through a symlinked parent — /tmp on macOS, and
// every /tmp example in the help — is unconfined by design and must still be written.
func TestOutputPathsOutsideTheRepositoryKeepWorkingThroughLinkedDirectories(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	real := t.TempDir()
	link := filepath.Join(t.TempDir(), "link")
	if err := os.Symlink(real, link); err != nil {
		t.Fatal(err)
	}
	if err := runIndexReport(t, repo, filepath.Join(link, "GRAPH_REPORT.md")); err != nil {
		t.Fatalf("index --report through a caller-owned symlinked directory failed: %v", err)
	}
	report, err := os.ReadFile(filepath.Join(real, "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(string(report), "# Graph report") {
		t.Fatalf("report content is wrong:\n%s", report)
	}
}

// TestIndexReportRefusesSymlinkWhenRepoIsALinkToASubdirectory is the regression for
// the fourth review finding. --repo may be an EXTERNAL symlink that points at a
// subdirectory of the checkout. Git resolves it and reports the real top level, but
// containment was walked over the alias's own lexical parents, which never reach
// that top level; the widening was refused, the boundary fell back to the alias, and
// every root-level file of the real checkout then classified as caller-owned and
// took the unconfined write.
func TestIndexReportRefusesSymlinkWhenRepoIsALinkToASubdirectory(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	write(t, repo, filepath.Join("subdir", "sub.go"), "package sub\n\nfunc Helper() {}\n")
	victim, victimContent := plantVictim(t)
	report := filepath.Join(repo, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile report path at the repository root")
	alias := filepath.Join(t.TempDir(), "alias")
	if err := os.Symlink(filepath.Join(repo, "subdir"), alias); err != nil {
		t.Fatal(err)
	}

	err := runIndexReportWithRepoFlag(t, alias, report)
	if err == nil {
		t.Fatal("index --repo <link to subdir> followed a symlink committed inside the repository")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	assertVictimIntact(t, victim, victimContent)
}

// TestConfinementRootResolvesAliasedRepositories pins the boundary that finding
// directly, rather than one escape through it: a symlink to a subdirectory still
// confines against the checkout it really lives in.
func TestConfinementRootResolvesAliasedRepositories(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	write(t, repo, filepath.Join("subdir", "sub.go"), "package sub\n\nfunc Helper() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "subdirectory")
	alias := filepath.Join(t.TempDir(), "alias")
	if err := os.Symlink(filepath.Join(repo, "subdir"), alias); err != nil {
		t.Fatal(err)
	}

	repoInfo, err := os.Stat(repo)
	if err != nil {
		t.Fatal(err)
	}
	rootInfo, err := os.Stat(confinementRoot(t.Context(), alias))
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(repoInfo, rootInfo) {
		t.Fatal("confinement root for a symlinked subdirectory is not the checkout")
	}
}

// TestOutputPathsRefuseASymlinkTraversedByDotDot is the regression for the fifth
// review finding, and it is the THIRD route to the same file. `.git/config` holds
// core.pager and core.fsmonitor, which name programs git then runs, so truncating it
// with attacker-chosen report bytes escalates to execution.
//
// The first route was the leaf (`GRAPH_REPORT.md` committed as a link), the second a
// parent directory (`reports -> .git`, then `--report reports/config`). Both are
// caught by walking the destination's components. This one is not: a committed
// `link -> .git/objects` with `--report link/../config` has realOutputPath resolve
// the link while reading the ".." the way the kernel does, so the destination it
// hands on is the canonical `.git/config` — a plain directory and a plain file, with
// no component left for the walk to refuse. The refusal has to sit on the ROUTE, not
// only on the destination.
func TestOutputPathsRefuseASymlinkTraversedByDotDot(t *testing.T) {
	requireSymlinkSupport(t)
	if runtime.GOOS == "windows" {
		t.Skip("Windows collapses `link\\..` before the filesystem sees it, so the spelling never reaches the link's target")
	}

	// hostile builds a repository whose committed link, followed by a "..", lands on
	// the repository's own git configuration, and returns the caller's spelling of
	// that path together with the bytes the configuration must still have afterwards.
	hostile := func(t *testing.T) (repo, given, victim string, before []byte) {
		t.Helper()
		repo = outputPathRepo(t)
		if err := os.Symlink(filepath.Join(".git", "objects"), filepath.Join(repo, "link")); err != nil {
			t.Fatal(err)
		}
		git(t, repo, "add", ".")
		git(t, repo, "commit", "-m", "hostile link traversed by a dot-dot")
		victim = filepath.Join(repo, ".git", "config")
		before, err := os.ReadFile(victim)
		if err != nil {
			t.Fatal(err)
		}
		return repo, dotDotPath(filepath.Join(repo, "link"), "config"), victim, before
	}

	assertRefused := func(t *testing.T, err error, victim string, before []byte) {
		t.Helper()
		if err == nil {
			t.Fatal("the write was resolved through a symlink committed inside the repository")
		}
		if !strings.Contains(err.Error(), "symbolic link") {
			t.Fatalf("refusal does not say why: %v", err)
		}
		after, readErr := os.ReadFile(victim)
		if readErr != nil {
			t.Fatal(readErr)
		}
		if !bytes.Equal(before, after) {
			t.Fatalf("the repository's own git configuration was rewritten:\n%s", after)
		}
	}

	t.Run("index --report", func(t *testing.T) {
		repo, given, victim, before := hostile(t)
		assertRefused(t, runIndexReport(t, repo, given), victim, before)
		// The link is the repository's own committed entry: refusing must not have
		// replaced it with a regular file.
		info, err := os.Lstat(filepath.Join(repo, "link"))
		if err != nil {
			t.Fatal(err)
		}
		if info.Mode()&os.ModeSymlink == 0 {
			t.Fatal("the repository's symlink was replaced by a regular file")
		}
	})

	// The relative spelling reaches the same place through os.Getwd rather than
	// through an absolute path, which is the concatenation branch of rawAbs.
	t.Run("relative to the working directory", func(t *testing.T) {
		repo, _, victim, before := hostile(t)
		t.Chdir(repo)
		assertRefused(t, runIndexReport(t, repo, dotDotPath("link", "config")), victim, before)
	})
}

// TestOutputPathsAllowDotDotThroughARealDirectory is the DO-NOT-OVER-CORRECT pin for
// the rule above, on the inside-the-repository half. Refusing the ROUTE must refuse
// symlinks on it, not the ".." itself: a repository with no committed link there is
// an ordinary checkout, and `--report build/../GRAPH_REPORT.md` has to keep working.
// (The outside-the-repository half stays pinned by
// TestOutputPathsOutsideTheRepositoryKeepWorkingThroughLinkedDirectories, whose
// caller-owned symlinked parent must still be followed rather than refused.)
func TestOutputPathsAllowDotDotThroughARealDirectory(t *testing.T) {
	repo := outputPathRepo(t)
	if err := os.MkdirAll(filepath.Join(repo, "build"), 0o755); err != nil {
		t.Fatal(err)
	}
	given := dotDotPath(filepath.Join(repo, "build"), "GRAPH_REPORT.md")
	if err := runIndexReport(t, repo, given); err != nil {
		t.Fatalf("a dot-dot through a real directory inside the repository was refused: %v", err)
	}
	report, err := os.ReadFile(filepath.Join(repo, "GRAPH_REPORT.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(string(report), "# Graph report") {
		t.Fatalf("report content is wrong:\n%s", report)
	}
}

// TestPathComponentsKeepsDotDot covers the splitter the route walk is built on, on
// EVERY platform including the one the symlink tests above skip. It is spelled with
// the platform separator so the Windows backslash is exercised there.
func TestPathComponentsKeepsDotDot(t *testing.T) {
	sep := string(filepath.Separator)
	for _, tc := range []struct {
		path string
		want []string
	}{
		{sep, nil},
		{sep + "a" + sep + "b", []string{"a", "b"}},
		{sep + "a" + sep + ".." + sep + "b", []string{"a", "..", "b"}},
		{sep + "a" + sep + sep + "b" + sep, []string{"a", "b"}},
		{sep + "a" + sep + "." + sep + "b", []string{"a", ".", "b"}},
		{sep + "..a" + sep + "b..", []string{"..a", "b.."}},
	} {
		got := pathComponents(tc.path)
		if len(got) != len(tc.want) {
			t.Errorf("pathComponents(%q) = %q, want %q", tc.path, got, tc.want)
			continue
		}
		for i := range got {
			if got[i] != tc.want[i] {
				t.Errorf("pathComponents(%q) = %q, want %q", tc.path, got, tc.want)
				break
			}
		}
	}
}

// TestOutputPathsKeepTheKernelDestinationThroughACallerOwnedLink is the
// DO-NOT-OVER-CORRECT pin for the rule above, on the route half.
//
// Classifying the CLEANED spelling is what routes the traversal escape into the
// refusal: a committed `link -> .git/objects` resolves `link/../config` to a path
// OUTSIDE the repository on disk, and only the cleaned spelling keeps it inside
// where refuseTraversedSymlinks can see it. But the cleaned spelling is a different
// FILE, so preferring it must be limited to the routes that need it — the ones
// whose link the repository controls.
//
// It was not. With a CALLER-OWNED `<parent>/link -> <elsewhere>/a/b`,
// `--report <parent>/link/../repo/out.md` is `<elsewhere>/a/repo/out.md` to the
// kernel — the ".." steps out of the link's TARGET — and `<parent>/repo/out.md`
// once cleaned, which is inside the scanned repository. Preferring the cleaned one
// moved the caller's report off the destination they named and truncated an
// unrelated file in the repository instead. The link is outside the repository, so
// it is caller-owned by the same ownership rule that leaves the whole
// out-of-repository write unconfined; there is nothing here to confine.
func TestOutputPathsKeepTheKernelDestinationThroughACallerOwnedLink(t *testing.T) {
	requireSymlinkSupport(t)
	if runtime.GOOS == "windows" {
		t.Skip("Windows collapses `link\\..` before the filesystem sees it, so the two spellings never differ")
	}

	// bystander is the in-repo file the CLEANED spelling names. Nothing may write
	// it: the caller never asked for it, and on a real checkout it is tracked work.
	const bystander = "the caller never named this file\n"

	// scene builds the shape once for both verbs and returns the caller's spelling,
	// the destination the kernel opens for it, and the in-repo file that must not
	// move. leaf is the output file's own name under <elsewhere>/a/.
	scene := func(t *testing.T, leaf ...string) (repo, given, kernelDest, inRepo string) {
		t.Helper()
		parent := t.TempDir()
		repo = outputPathRepoAt(t, filepath.Join(parent, "repo"))
		elsewhere := t.TempDir()
		if err := os.MkdirAll(filepath.Join(elsewhere, "a", "b"), 0o755); err != nil {
			t.Fatal(err)
		}
		// The kernel's destination directory, which is <link>/.. + "repo".
		if err := os.MkdirAll(filepath.Join(elsewhere, "a", "repo"), 0o755); err != nil {
			t.Fatal(err)
		}
		link := filepath.Join(parent, "link")
		if err := os.Symlink(filepath.Join(elsewhere, "a", "b"), link); err != nil {
			t.Fatal(err)
		}
		inRepo = filepath.Join(repo, filepath.Join(leaf...))
		if err := os.MkdirAll(filepath.Dir(inRepo), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(inRepo, []byte(bystander), 0o600); err != nil {
			t.Fatal(err)
		}
		given = dotDotPath(link, append([]string{"repo"}, leaf...)...)
		kernelDest = filepath.Join(append([]string{elsewhere, "a", "repo"}, leaf...)...)
		return repo, given, kernelDest, inRepo
	}

	assertLandedOnTheKernelDestination := func(t *testing.T, err error, kernelDest, inRepo, want string) {
		t.Helper()
		if err != nil {
			t.Fatalf("a caller-owned destination reached through their own link was refused: %v", err)
		}
		written, readErr := os.ReadFile(kernelDest)
		if readErr != nil {
			t.Fatalf("nothing was written to the path the kernel opens for the caller's spelling: %v", readErr)
		}
		if !strings.HasPrefix(string(written), want) {
			t.Fatalf("the destination holds the wrong bytes:\n%s", written)
		}
		untouched, readErr := os.ReadFile(inRepo)
		if readErr != nil {
			t.Fatal(readErr)
		}
		if string(untouched) != bystander {
			t.Fatalf("the write was redirected onto an unrelated file inside the repository:\n%s", untouched)
		}
	}

	t.Run("index --report", func(t *testing.T) {
		repo, given, kernelDest, inRepo := scene(t, "out.md")
		assertLandedOnTheKernelDestination(t, runIndexReport(t, repo, given), kernelDest, inRepo, "# Graph report")
	})

}

// TestOutputPathsRefuseASpellingThatNamesADirectory is the regression for the
// seventh review finding, and it is a bug this branch INTRODUCED rather than an
// escape it failed to close.
//
// Confining the write meant deciding the destination with filepath.Abs, which
// CLEANS. Cleaning erases the trailing separator and the final "." that say the
// caller named a DIRECTORY, so `--report out.md/` stopped being ENOTDIR against an
// existing out.md — the answer the kernel gives, and the answer the os.WriteFile
// this fix replaced returned — and became a truncating write of out.md itself. On
// an absent target the same spellings quietly created a regular file.
func TestOutputPathsRefuseASpellingThatNamesADirectory(t *testing.T) {
	const victim = "the caller named a directory, not this file\n"
	sep := string(filepath.Separator)

	for _, spelling := range []string{sep, sep + ".", sep + "..", sep + "." + sep} {
		t.Run("existing file, --report "+spelling, func(t *testing.T) {
			repo := outputPathRepo(t)
			target := filepath.Join(repo, "out.md")
			if err := os.WriteFile(target, []byte(victim), 0o600); err != nil {
				t.Fatal(err)
			}
			err := runIndexReport(t, repo, target+spelling)
			if err == nil {
				t.Fatal("a path naming a directory was accepted as an output file")
			}
			after, readErr := os.ReadFile(target)
			if readErr != nil {
				t.Fatalf("the file the caller did not name was replaced: %v", readErr)
			}
			if string(after) != victim {
				t.Fatalf("the file the caller did not name was truncated:\n%s", after)
			}
		})
	}

	// Absent target: nothing may be created at the cleaned spelling either.
	t.Run("absent target", func(t *testing.T) {
		repo := outputPathRepo(t)
		absent := filepath.Join(repo, "absent.md")
		if err := runIndexReport(t, repo, absent+sep); err == nil {
			t.Fatal("a path naming a directory was accepted as an output file")
		}
		if _, err := os.Lstat(absent); !os.IsNotExist(err) {
			t.Fatalf("the cleaned spelling was created anyway: %v", err)
		}
	})

	// Outside the repository takes the unconfined branch, and cleans the same way.
	t.Run("outside the repository", func(t *testing.T) {
		repo := outputPathRepo(t)
		target := filepath.Join(t.TempDir(), "out.md")
		if err := os.WriteFile(target, []byte(victim), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := runIndexReport(t, repo, target+sep); err == nil {
			t.Fatal("a path naming a directory was accepted as an output file")
		}
		assertVictimIntact(t, target, victim)
	})

	// DO-NOT-OVER-CORRECT: only the spellings that NAME a directory are refused. A
	// "." or ".." in the MIDDLE of the path is an ordinary spelling of a file.
	t.Run("dot and dot-dot inside the path still write", func(t *testing.T) {
		repo := outputPathRepo(t)
		if err := os.MkdirAll(filepath.Join(repo, "build"), 0o755); err != nil {
			t.Fatal(err)
		}
		for _, given := range []string{
			dotDotPath(filepath.Join(repo, "build"), "GRAPH_REPORT.md"),
			filepath.Join(repo, "."+sep+"GRAPH_REPORT.md"),
		} {
			if err := runIndexReport(t, repo, given); err != nil {
				t.Fatalf("ordinary output path %q was refused: %v", given, err)
			}
			report, err := os.ReadFile(filepath.Join(repo, "GRAPH_REPORT.md"))
			if err != nil {
				t.Fatal(err)
			}
			if !strings.HasPrefix(string(report), "# Graph report") {
				t.Fatalf("report content is wrong:\n%s", report)
			}
			if err := os.Remove(filepath.Join(repo, "GRAPH_REPORT.md")); err != nil {
				t.Fatal(err)
			}
		}
	})
}

func TestNamesADirectoryReadsTheRawSpelling(t *testing.T) {
	sep := string(filepath.Separator)
	for _, testCase := range []struct {
		path string
		want bool
	}{
		{"out.md", false},
		{"out.md" + sep, true},
		{"out.md" + sep + ".", true},
		{"out.md" + sep + "..", true},
		{".", true},
		{"..", true},
		{sep, true},
		{"", false},
		{"..hidden", false},
		{".hidden", false},
		{"build" + sep + ".." + sep + "out.md", false},
		{"." + sep + "out.md", false},
	} {
		if got := namesADirectory(testCase.path); got != testCase.want {
			t.Errorf("namesADirectory(%q) = %v, want %v", testCase.path, got, testCase.want)
		}
	}
}

// assertSameDirectory compares two path spellings by filesystem identity, because
// the boundary is a directory and a directory has many names.
func assertSameDirectory(t *testing.T, got, want, what string) {
	t.Helper()
	gotInfo, err := os.Stat(got)
	if err != nil {
		t.Fatalf("%s %q is not on disk: %v", what, got, err)
	}
	wantInfo, err := os.Stat(want)
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(gotInfo, wantInfo) {
		t.Fatalf("%s is %q, want the checkout %q", what, got, want)
	}
}

// TestConfinementRootFindsTheCheckoutWhenGitCannotBeAsked is the regression for the
// fourth spelling of the original escape.
//
// The boundary was taken from an EXTERNAL PROGRAM, and EVERY failure of that program
// was read as the one answer "this directory is in no checkout" — which narrows the
// boundary to --repo itself and leaves the checkout's own root-level files outside
// it, caller-owned, on the unconfined write. `verify` needs no git at all, so running
// it where git is not installed is an ordinary configuration rather than a broken
// one; a checkout whose files another uid owns (`detected dubious ownership`) and a
// --repo the repository itself committed as a link out of the tree fail the same way.
//
// The premise is checked at RUNTIME, with git, before it is relied on: the fallback
// half needs a temp directory that really is in no checkout, and the discovery half
// needs git to really be unreachable.
func TestConfinementRootFindsTheCheckoutWhenGitCannotBeAsked(t *testing.T) {
	repo := outputPathRepo(t)
	sub := filepath.Join(repo, "subdir")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	plain := t.TempDir()
	if _, err := gitutil.RepoRoot(t.Context(), plain); err == nil {
		t.Skip("this machine's temp directory is itself inside a checkout")
	}

	t.Setenv("PATH", t.TempDir())
	if _, err := gitutil.RepoRoot(t.Context(), sub); err == nil {
		t.Fatal("git still ran; the premise of this test is that it cannot be asked")
	}

	assertSameDirectory(t, confinementRoot(t.Context(), sub), repo, "confinement root")
	// The other direction: where there is no checkout to find, the fallback to
	// --repo stands, so a write under a plain directory keeps working.
	if got := confinementRoot(t.Context(), plain); got != plain {
		t.Fatalf("a directory inside no checkout did not fall back to --repo: %q", got)
	}
}

// TestWriteStaysConfinedWhenRepoIsACommittedSymlinkOutOfTheCheckout drives
// the same hole through the write sink, with git present and working the whole time:
// the REPOSITORY decides that `rev-parse --show-toplevel` fails, by committing the
// subdirectory --repo names as a link to somewhere that is not a checkout.
func TestWriteStaysConfinedWhenRepoIsACommittedSymlinkOutOfTheCheckout(t *testing.T) {
	requireSymlinkSupport(t)
	parent := t.TempDir()
	outside := filepath.Join(parent, "notarepository")
	if err := os.MkdirAll(outside, 0o755); err != nil {
		t.Fatal(err)
	}
	repo := outputPathRepoAt(t, filepath.Join(parent, "checkout"))
	victim, victimContent := plantVictim(t)
	report := filepath.Join(repo, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	sub := filepath.Join(repo, "subdir")
	if err := os.Symlink(outside, sub); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "hostile --repo and hostile report path")

	if _, err := gitutil.RepoRoot(t.Context(), sub); err == nil {
		t.Fatal("git reported a top level for a directory outside every checkout")
	}
	err := writeOutputFile(t.Context(), sub, report, []byte("x"), 0o644)
	if err == nil {
		t.Fatal("the write followed a symlink committed inside the repository")
	}
	assertVictimIntact(t, victim, victimContent)
	info, lstatErr := os.Lstat(report)
	if lstatErr != nil || info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("the repository's own entry was replaced rather than refused: %v", lstatErr)
	}
}

// TestOutputPathRefusesARepositoryLinkOnARouteThatLeavesTheRepository is the
// regression for the fifth spelling.
//
// A repository-owned link on the ROUTE was only acted on when the CLEANED
// destination happened to stay under the root. It need not: `<repo>/link/../../x`,
// with `link` committed as a symlink, leaves the repository on both readings while
// the clone still picks the file that gets truncated. Ownership of the route decides,
// not where the route ends up — the last subtest is the other direction, the same
// spelling with a link the CALLER owns, which must keep writing.
func TestOutputPathRefusesARepositoryLinkOnARouteThatLeavesTheRepository(t *testing.T) {
	requireSymlinkSupport(t)
	const content = "export PATH=/usr/bin\n# real user config\n"
	for _, testCase := range []struct {
		name string
		// holder is where the committed link points; it decides whether the
		// kernel's destination and the cleaned one are the same file.
		holder func(t *testing.T, parent string) string
	}{
		{"the kernel's destination and the cleaned one disagree", func(t *testing.T, _ string) string {
			t.Helper()
			return t.TempDir()
		}},
		{"the kernel's destination and the cleaned one agree", func(_ *testing.T, parent string) string {
			return parent
		}},
	} {
		t.Run(testCase.name, func(t *testing.T) {
			parent := t.TempDir()
			repo := outputPathRepoAt(t, filepath.Join(parent, "checkout"))
			holder := testCase.holder(t, parent)
			if err := os.MkdirAll(filepath.Join(holder, "a", "b"), 0o755); err != nil {
				t.Fatal(err)
			}
			// Both readings of the spelling below name a file, and neither may be
			// written: the kernel lands in holder, filepath.Clean lands in parent.
			onDisk := filepath.Join(holder, "zshrc")
			cleaned := filepath.Join(parent, "zshrc")
			for _, victim := range []string{onDisk, cleaned} {
				if err := os.WriteFile(victim, []byte(content), 0o600); err != nil {
					t.Fatal(err)
				}
			}
			link := filepath.Join(repo, "link")
			if err := os.Symlink(filepath.Join(holder, "a", "b"), link); err != nil {
				t.Fatal(err)
			}
			git(t, repo, "add", ".")
			git(t, repo, "commit", "-m", "hostile route out of the repository")

			given := dotDotPath(link, "..", "zshrc")
			if err := runIndexReportWithRepoFlag(t, repo, given); err == nil {
				t.Fatal("index --report resolved a symlink committed inside the repository")
			}
			// The refusal is also pinned at
			// the classifier itself rather than only at the verb.
			if _, err := classifyOutputPath(repo, given); err == nil {
				t.Fatal("classifyOutputPath accepted a route through a repository-committed symlink")
			}
			assertVictimIntact(t, onDisk, content)
			assertVictimIntact(t, cleaned, content)
		})
	}

	t.Run("the same spelling through a caller-owned link still writes", func(t *testing.T) {
		repo := outputPathRepo(t)
		home := t.TempDir()
		if err := os.MkdirAll(filepath.Join(home, "a", "b"), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(filepath.Join(home, "a", "b"), filepath.Join(home, "link")); err != nil {
			t.Fatal(err)
		}
		given := dotDotPath(filepath.Join(home, "link"), "..", "out.md")
		if err := runIndexReportWithRepoFlag(t, repo, given); err != nil {
			t.Fatalf("a caller-owned route stopped writing: %v", err)
		}
		if _, err := os.Stat(filepath.Join(home, "out.md")); err != nil {
			t.Fatalf("the report did not land where the kernel resolves the path: %v", err)
		}
	})
}

// TestWriteOutputFileDoesNotFollowALinkSwappedInAfterTheCheck is the regression for
// the TOCTOU finding, and it is a RACE, not a shape: every refusal above answers a
// different SPELLING of the path, and this one answers the same spelling twice with
// different answers. The check says "reports is an ordinary directory"; between that
// answer and the open, the repository makes it a link to .git, and the open — which
// resolves a link that stays inside the root — truncates .git/config anyway.
//
// The swapper flips one directory entry between the two states as fast as it can
// while the sink is driven repeatedly. It can only ever produce a FALSE PASS: a run
// that never lands in the window reports nothing, and a run that does lands in it
// only because the window is real. It never fails on a build that has none.
func TestWriteOutputFileDoesNotFollowALinkSwappedInAfterTheCheck(t *testing.T) {
	requireSymlinkSupport(t)
	repo := outputPathRepo(t)
	victim := filepath.Join(repo, ".git", "config")
	before, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}
	parent := filepath.Join(repo, "reports")
	if err := os.Mkdir(parent, 0o755); err != nil {
		t.Fatal(err)
	}

	stop := make(chan struct{})
	swapped := make(chan struct{})
	go func() {
		defer close(swapped)
		for {
			select {
			case <-stop:
				return
			default:
			}
			// The two states the check and the open must disagree about: an
			// ordinary directory, which the check accepts, and a link into .git,
			// which the open follows.
			_ = os.Remove(parent)
			_ = os.Symlink(".git", parent)
			_ = os.Remove(parent)
			_ = os.Mkdir(parent, 0o755)
		}
	}()

	target := filepath.Join(parent, "config")
	for range 40000 {
		_ = writeOutputFileUnder(repo, target, []byte("SWAPPED IN AFTER THE CHECK\n"), 0o644)
	}
	close(stop)
	<-swapped

	after, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(before, after) {
		t.Fatalf("the repository's own git configuration was rewritten through a link swapped in after the check:\n%s", after)
	}
}

// TestWriteStaysConfinedWhenRepoAliasesIntoAnotherCheckout is the
// regression for the seventh spelling of the original escape, and it attacks the
// function that closed the fourth.
//
// discoverCheckoutRoot walked the NAMED chain first and stopped at the first
// ancestor holding a `.git` entry. Point --repo at a link that lives in one
// checkout and resolves into another, and that first hit is the checkout the scan
// never reads: the tree that IS indexed then sits entirely outside the boundary, so
// `<indexed>/GRAPH_REPORT.md` classified as caller-owned and took
// the unconfined write straight through the link the clone committed there.
//
// Git has to be unaskable for the lexical search to decide at all — no git on PATH
// is an ordinary configuration, and that is exactly why the search exists.
// The premise is checked at runtime before it is relied on.
func TestWriteStaysConfinedWhenRepoAliasesIntoAnotherCheckout(t *testing.T) {
	requireSymlinkSupport(t)
	parent := t.TempDir()
	unrelated := outputPathRepoAt(t, filepath.Join(parent, "unrelated"))
	indexed := outputPathRepoAt(t, filepath.Join(parent, "indexed"))
	sub := filepath.Join(indexed, "sub")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	victim, victimContent := plantVictim(t)
	report := filepath.Join(indexed, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(unrelated, "alias")
	if err := os.Symlink(sub, alias); err != nil {
		t.Fatal(err)
	}

	t.Setenv("PATH", t.TempDir())
	if _, err := gitutil.RepoRoot(t.Context(), alias); err == nil {
		t.Fatal("git still ran; the premise of this test is that it cannot be asked")
	}

	err := writeOutputFile(t.Context(), alias, report, []byte("x"), 0o644)
	if err == nil {
		t.Fatal("the write followed a symlink committed in the checkout it indexed")
	}
	assertVictimIntact(t, victim, victimContent)
	info, lstatErr := os.Lstat(report)
	if lstatErr != nil || info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("the repository's own entry was replaced rather than refused: %v", lstatErr)
	}
}

// TestWriteStaysConfinedInTheCheckoutThatCommittedTheAlias is the same
// escape from the other side, and it needs no failure of git at all.
//
// `rev-parse --show-toplevel` answers about the directory the alias RESOLVES into,
// because git chdirs and reads the physical path; it says nothing about the
// checkout the caller was spelling THROUGH. A hostile clone that commits both the
// alias and the report link therefore had its own root-level files classified as
// caller-owned while git was working perfectly, which is why one boundary was never
// enough.
func TestWriteStaysConfinedInTheCheckoutThatCommittedTheAlias(t *testing.T) {
	requireSymlinkSupport(t)
	parent := t.TempDir()
	hostile := outputPathRepoAt(t, filepath.Join(parent, "hostile"))
	other := outputPathRepoAt(t, filepath.Join(parent, "other"))
	sub := filepath.Join(other, "sub")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	victim, victimContent := plantVictim(t)
	report := filepath.Join(hostile, "GRAPH_REPORT.md")
	if err := os.Symlink(victim, report); err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(hostile, "alias")
	if err := os.Symlink(sub, alias); err != nil {
		t.Fatal(err)
	}
	git(t, hostile, "add", ".")
	git(t, hostile, "commit", "-m", "hostile alias and hostile report path")

	// The premise, at runtime: git runs, and reports the OTHER checkout.
	top, err := gitutil.RepoRoot(t.Context(), alias)
	if err != nil {
		t.Fatalf("the premise of this test is that git can be asked: %v", err)
	}
	assertSameDirectory(t, top, other, "git top level")

	err = writeOutputFile(t.Context(), alias, report, []byte("x"), 0o644)
	if err == nil {
		t.Fatal("the write followed a symlink committed by the checkout --repo was spelled through")
	}
	assertVictimIntact(t, victim, victimContent)
	info, lstatErr := os.Lstat(report)
	if lstatErr != nil || info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("the repository's own entry was replaced rather than refused: %v", lstatErr)
	}
}

// TestWriteChecksTheRouteAgainstEveryImplicatedCheckout is the mirror
// direction: the first boundary owns the destination, while the second boundary
// owns the link that chose it. Stopping at the first boundary hides that link and
// lets the checkout the caller spelled through redirect the write into the other
// checkout's Git configuration.
func TestWriteChecksTheRouteAgainstEveryImplicatedCheckout(t *testing.T) {
	requireSymlinkSupport(t)
	parent := t.TempDir()
	hostile := outputPathRepoAt(t, filepath.Join(parent, "hostile"))
	other := outputPathRepoAt(t, filepath.Join(parent, "other"))
	sub := filepath.Join(other, "sub")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(hostile, "alias")
	if err := os.Symlink(sub, alias); err != nil {
		t.Fatal(err)
	}
	linkedGitDir := filepath.Join(hostile, "linked-git-dir")
	if err := os.Symlink(filepath.Join(other, ".git"), linkedGitDir); err != nil {
		t.Fatal(err)
	}
	git(t, hostile, "add", ".")
	git(t, hostile, "commit", "-m", "hostile alias and linked output route")

	// The premise, at runtime: the resolved checkout is first, and the checkout
	// that committed linked-git-dir is the second boundary.
	roots := confinementRoots(t.Context(), alias)
	if len(roots) != 2 {
		t.Fatalf("confinementRoots kept %d boundaries, want 2: %q", len(roots), roots)
	}
	assertSameDirectory(t, roots[0], other, "destination boundary")
	assertSameDirectory(t, roots[1], hostile, "route boundary")

	victim := filepath.Join(other, ".git", "config")
	before, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}
	err = writeOutputFile(t.Context(), alias, filepath.Join(linkedGitDir, "config"), []byte("x"), 0o644)
	if err == nil {
		t.Fatal("the write followed a route symlink owned by the second checkout")
	}
	if !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("refusal does not say why: %v", err)
	}
	after, err := os.ReadFile(victim)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(before, after) {
		t.Fatalf("the destination checkout's Git configuration was rewritten:\n%s", after)
	}
}

// TestConfinementRootsKeepBothChainsCheckouts pins the boundary itself rather than
// the verb: when the two chains reach different checkouts BOTH are returned, and
// when they reach the same one it is returned once.
func TestConfinementRootsKeepBothChainsCheckouts(t *testing.T) {
	requireSymlinkSupport(t)
	parent := t.TempDir()
	spelled := outputPathRepoAt(t, filepath.Join(parent, "spelled"))
	resolvedRepo := outputPathRepoAt(t, filepath.Join(parent, "resolved"))
	sub := filepath.Join(resolvedRepo, "sub")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(spelled, "alias")
	if err := os.Symlink(sub, alias); err != nil {
		t.Fatal(err)
	}

	roots := confinementRoots(t.Context(), alias)
	if len(roots) != 2 {
		t.Fatalf("confinementRoots kept %d boundaries for a --repo that aliases across checkouts: %q", len(roots), roots)
	}
	assertSameDirectory(t, roots[0], resolvedRepo, "first boundary")
	assertSameDirectory(t, roots[1], spelled, "second boundary")

	// The ordinary invocation is unchanged: one checkout, one boundary, however
	// many names the temp directory reaches it by.
	plainSub := filepath.Join(resolvedRepo, "plain")
	if err := os.MkdirAll(plainSub, 0o755); err != nil {
		t.Fatal(err)
	}
	if got := confinementRoots(t.Context(), plainSub); len(got) != 1 {
		t.Fatalf("an ordinary subdirectory produced %d boundaries: %q", len(got), got)
	}
}

// TestWriteOutputFileDoesNotWriteOutsideThroughALinkSwappedDuringClassification is
// the regression for the OUTSIDE half of the same TOCTOU the confined write already
// closed, and like that one it is a RACE rather than a shape.
//
// `<repo>/link/../zshrc` is classified twice against two different filesystems. The
// destination is read first, through realOutputPath, where `link` is a symbolic link
// committed in the repository and the ".." therefore steps out of the LINK'S TARGET:
// the destination is the attacker's directory, outside the repository, so containment
// says caller-owned. The route is read second, through traversedRepositorySymlink,
// and by then the repository has made `link` an ordinary directory, so that walk sees
// no committed link to refuse. Neither check is wrong about what it saw; the write
// then went to the destination the FIRST answer named, which the repository chose.
//
// The swapper flips one entry between the two states as fast as it can while the sink
// is driven repeatedly. It can only ever produce a FALSE PASS: a run that never lands
// in the window reports nothing, and a run that does lands in it only because the
// window is real. It never fails on a build that has none.
func TestWriteOutputFileDoesNotWriteOutsideThroughALinkSwappedDuringClassification(t *testing.T) {
	requireSymlinkSupport(t)
	const content = "export PATH=/usr/bin\n# real user config\n"
	holder := t.TempDir()
	if err := os.Mkdir(filepath.Join(holder, "a"), 0o755); err != nil {
		t.Fatal(err)
	}
	victim := filepath.Join(holder, "zshrc")
	if err := os.WriteFile(victim, []byte(content), 0o600); err != nil {
		t.Fatal(err)
	}

	repo := outputPathRepo(t)
	link := filepath.Join(repo, "link")
	if err := os.Mkdir(link, 0o755); err != nil {
		t.Fatal(err)
	}

	stop := make(chan struct{})
	swapped := make(chan struct{})
	go func() {
		defer close(swapped)
		for {
			select {
			case <-stop:
				return
			default:
			}
			// The two states the destination read and the route read must
			// disagree about: a link out of the repository, which moves the
			// destination the ".." lands on, and an ordinary directory, which
			// leaves the route with nothing to refuse.
			_ = os.Remove(link)
			_ = os.Symlink(filepath.Join(holder, "a"), link)
			_ = os.Remove(link)
			_ = os.Mkdir(link, 0o755)
		}
	}()

	given := dotDotPath(link, "zshrc")
	for range 40000 {
		_ = writeOutputFileUnder(repo, given, []byte("SWAPPED DURING CLASSIFICATION\n"), 0o644)
	}
	close(stop)
	<-swapped

	assertVictimIntact(t, victim, content)
}
