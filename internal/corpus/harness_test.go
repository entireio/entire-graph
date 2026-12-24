package corpus_test

import (
	"crypto/sha256"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
)

// A companion that is missing, present but not a program, or a program that
// exits at once must stop the corpus before any fixture is compared or any
// golden written: none of those failures may read as a fixture's output.
func TestBrokenEngineStopsTheCorpus(t *testing.T) {
	real := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if real == "" {
		t.Fatal("set ENTIRE_GRAPH_RUST_BINARY to the standalone-graph companion")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	bin := t.TempDir()
	notAProgram := filepath.Join(bin, "garbage-standalone-graph")
	if runtime.GOOS == "windows" {
		notAProgram += ".exe"
	}
	if err := os.WriteFile(notAProgram, []byte("this is not an executable\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	broken := map[string]string{
		"missing":       filepath.Join(bin, "missing-standalone-graph"),
		"not a program": notAProgram,
	}
	if runtime.GOOS != "windows" {
		exits := filepath.Join(bin, "exits-standalone-graph")
		if err := os.WriteFile(exits, []byte("#!/bin/sh\nexit 3\n"), 0o755); err != nil {
			t.Fatal(err)
		}
		broken["exits at once"] = exits
	}
	for name, path := range broken {
		t.Run(name, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_RUST_BINARY", path)
			err := probeEngine(t.TempDir())
			if err == nil {
				t.Fatal("the probe built a repository with a broken companion")
			}
			if fixtureRefusal(err) {
				t.Fatalf("%v would be recorded as a fixture's output", err)
			}
		})
	}
	// Control: the real companion passes the probe.
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", real)
	if err := probeEngine(t.TempDir()); err != nil {
		t.Fatalf("probe with the real companion: %v", err)
	}
}

// The per-user excludes and attributes files apply to `git add` even when
// GIT_CONFIG_GLOBAL names nothing. Neither may change what a fixture commits.
func TestFixtureCommitIgnoresUserGitFiles(t *testing.T) {
	home := t.TempDir()
	if err := os.MkdirAll(filepath.Join(home, "git"), 0o755); err != nil {
		t.Fatal(err)
	}
	for name, content := range map[string]string{"ignore": "*.json\n", "attributes": "*.cs text eol=lf\n"} {
		if err := os.WriteFile(filepath.Join(home, "git", name), []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("XDG_CONFIG_HOME", home)
	files := []corpus.File{
		// The fixture's own ignore file routes it through Git.
		{Path: ".gitignore", Data: []byte("*.log\n")},
		{Path: "settings.local.json", Data: []byte("{}\n")},
		{Path: "crlf.cs", Data: []byte("class A {}\r\n")},
		{Path: "drop.log", Data: []byte("x\n")},
	}
	dir := t.TempDir()
	if err := corpus.WriteDir(dir, files); err != nil {
		t.Fatal(err)
	}
	commitFixture(t, dir, files)
	if got := git(t, dir, "ls-tree", "-r", "--name-only", "HEAD"); got != ".gitignore\ncrlf.cs\nsettings.local.json" {
		t.Fatalf("committed files:\n%s\nwant the fixture's own .gitignore to be the only rule applied", got)
	}
	raw := git(t, dir, "cat-file", "-s", "HEAD:crlf.cs")
	if raw != "12" {
		t.Fatalf("crlf.cs committed as %s bytes, want its 12 bytes unconverted", raw)
	}
}

// TestGapNotesStillHold keeps each known gap tied to its golden. Every .gap
// note ends with check lines that hold while the described wrong output is
// recorded: "check: shows <prefix>" needs a golden line starting with the
// prefix (the wrong line), "check: lacks <prefix>" needs none (the line a
// fix would add). When -update records output where a check stops holding,
// this test fails until the note is removed or rewritten; a note without
// checks fails at once. A lacks check names the line it expects a fix to
// add, so a fix that spells that line differently (another kind, name or
// signature suffix) leaves it holding: only shows checks are certain to
// notice a fix, and 88 notes have none because the gap is a missing line.
func TestGapNotesStillHold(t *testing.T) {
	notes := 0
	for _, name := range listFixtures(t) {
		base := filepath.Join("testdata", filepath.FromSlash(name))
		note, err := os.ReadFile(base + ".gap")
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			t.Fatal(err)
		}
		notes++
		golden, err := os.ReadFile(base + ".golden")
		if err != nil {
			t.Fatal(err)
		}
		lines := strings.Split(string(golden), "\n")
		checks := 0
		for _, line := range strings.Split(string(note), "\n") {
			rest, ok := strings.CutPrefix(line, "check: ")
			if !ok {
				continue
			}
			checks++
			kind, prefix, _ := strings.Cut(rest, " ")
			found := false
			for _, golden := range lines {
				if strings.HasPrefix(golden, prefix) {
					found = true
					break
				}
			}
			switch {
			case prefix == "" || (kind != "shows" && kind != "lacks"):
				t.Errorf("testdata/%s.gap: malformed %q; want \"check: shows <prefix>\" or \"check: lacks <prefix>\"", name, line)
			case kind == "shows" && !found:
				t.Errorf("testdata/%s.gap: the golden no longer shows %q; if the gap is fixed, delete the note, else update its checks", name, prefix)
			case kind == "lacks" && found:
				t.Errorf("testdata/%s.gap: the golden now has %q; if the gap is fixed, delete the note, else update its checks", name, prefix)
			}
		}
		if checks == 0 {
			t.Errorf("testdata/%s.gap has no check lines, so nothing notices when the gap closes", name)
		}
	}
	if notes == 0 {
		t.Fatal("non-vacuity: no .gap notes found")
	}
}

// TestPlainPathMatchesGitPath replays a fixed sample through both paths and
// requires identical output: every cases/ fixture and every fixture whose
// name hashes into the first 1/24 of the range (about 70), each where it is
// eligible for the plain path. The whole corpus on the Git path runs with
// ENTIRE_GRAPH_CORPUS_GIT_PATH=1.
func TestPlainPathMatchesGitPath(t *testing.T) {
	skipCorpusReplay(t)
	requireEngine(t)
	compared := 0
	for _, name := range listFixtures(t) {
		sum := sha256.Sum256([]byte(name))
		if !strings.HasPrefix(name, "cases/") && sum[0] >= 256/24 {
			continue
		}
		data, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".fixture"))
		if err != nil {
			t.Fatal(err)
		}
		files, err := corpus.Parse(data)
		if err != nil {
			t.Fatal(err)
		}
		if !plainEligible(files) || (runtime.GOOS == "windows" && !allWindowsSafe(files)) {
			continue
		}
		compared++
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			fixtureSlots <- struct{}{}
			defer func() { <-fixtureSlots }()
			if plain, viaGit := buildFixture(t, files, true), buildFixture(t, files, false); plain != viaGit {
				t.Fatalf("plain-directory output differs from the Git path:\n%s", lineDiff(viaGit, plain))
			}
		})
	}
	if compared < 50 {
		t.Fatalf("compared only %d fixtures, want at least 50", compared)
	}
	// Control: an untracked dist/ directory is skipped by the worktree walk,
	// so this fixture must stay on the Git path, and the two paths do differ
	// for it; the comparison above can see a difference.
	t.Run("control", func(t *testing.T) {
		data, err := os.ReadFile(filepath.Join("testdata", "corpus", "case-0316.fixture"))
		if err != nil {
			t.Fatal(err)
		}
		files, err := corpus.Parse(data)
		if err != nil {
			t.Fatal(err)
		}
		if plainEligible(files) {
			t.Fatal("a fixture with an untracked dist/ directory was routed to the plain path")
		}
		if buildFixture(t, files, true) == buildFixture(t, files, false) {
			t.Fatal("the two paths agree on a fixture where the worktree walk skips dist/")
		}
	})
}
