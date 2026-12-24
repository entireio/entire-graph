package corpus_test

import (
	"crypto/sha256"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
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
	// A plain build under a temporary directory inside a Git repository
	// would be read as part of that repository; the corpus replay then uses
	// the Git path only, and there is no plain path to compare.
	if tempInsideRepository() {
		if os.Getenv("CI") == "true" {
			t.Fatalf("the temporary directory %s lies inside a Git repository, so the plain path cannot be compared in CI", os.TempDir())
		}
		t.Skipf("the temporary directory %s lies inside a Git repository; set TMPDIR outside it to compare the paths", os.TempDir())
	}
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

// TestUntrackedSkippedDirsCoverTheProvider keeps untrackedSkippedDirs in step
// with the provider: every directory name its working-tree walk skips when
// untracked must send a fixture to the Git path, or that fixture would be
// replayed from a walk that differs from a commit.
func TestUntrackedSkippedDirsCoverTheProvider(t *testing.T) {
	source := filepath.Join("..", "sem", "provider.go")
	file, err := parser.ParseFile(token.NewFileSet(), source, nil, 0)
	if err != nil {
		t.Fatal(err)
	}
	found := map[string]bool{}
	for _, decl := range file.Decls {
		fn, ok := decl.(*ast.FuncDecl)
		if !ok || (fn.Name.Name != "isAmbiguousVendoredDirName" && fn.Name.Name != "isInstalledDependencyDirName") {
			continue
		}
		found[fn.Name.Name] = true
		ast.Inspect(fn.Body, func(n ast.Node) bool {
			sw, ok := n.(*ast.SwitchStmt)
			if !ok {
				return true
			}
			if tag, ok := sw.Tag.(*ast.Ident); !ok || tag.Name != "name" {
				return false
			}
			for _, stmt := range sw.Body.List {
				for _, expr := range stmt.(*ast.CaseClause).List {
					lit, ok := expr.(*ast.BasicLit)
					if !ok || lit.Kind != token.STRING {
						t.Errorf("%s: case %T is not a string literal; extend this test", fn.Name.Name, expr)
						continue
					}
					name, err := strconv.Unquote(lit.Value)
					if err != nil {
						t.Fatal(err)
					}
					if !untrackedSkippedDirs[name] {
						t.Errorf("provider skips untracked %q (%s) but untrackedSkippedDirs lacks it", name, fn.Name.Name)
					}
				}
			}
			return false
		})
	}
	if len(found) != 2 {
		t.Fatalf("found %v in %s; the provider's skip predicates moved, update this test and plainPath", found, source)
	}
}

// -update records goldens on the committed-tree Git path they describe, never
// from the plain-directory replay.
func TestUpdateRecordsOnTheGitPath(t *testing.T) {
	files := []corpus.File{{Path: "a.py", Data: []byte("x = 1\n")}}
	if !plainEligible(files) {
		t.Fatal("control: a one-file fixture should be eligible for the plain path")
	}
	saved := *update
	defer func() { *update = saved }()
	*update = true
	if plainPath(files) {
		t.Fatal("-update would record this fixture's golden from the plain-directory path")
	}
}

// The skip guard: outside CI a skip is a skip; under CI=true it fails unless
// the job names who replays the corpus instead.
func TestCorpusSkipGuard(t *testing.T) {
	for _, c := range []struct {
		name       string
		race       bool
		env        map[string]string
		skip, fail bool
	}{
		{"plain run", false, nil, false, false},
		{"plain run in CI", false, map[string]string{"CI": "true"}, false, false},
		{"race locally", true, nil, true, false},
		{"skip variable locally", false, map[string]string{"ENTIRE_GRAPH_SKIP_CORPUS": "1"}, true, false},
		{"race in CI", true, map[string]string{"CI": "true"}, true, true},
		{"skip variable in CI", false, map[string]string{"CI": "true", "ENTIRE_GRAPH_SKIP_CORPUS": "1"}, true, true},
		{"race in CI, replayed elsewhere", true, map[string]string{"CI": "true", "ENTIRE_GRAPH_CORPUS_REPLAYED_BY": "test (ubuntu-latest)"}, true, false},
		{"skip variable in CI, replayed elsewhere", false, map[string]string{"CI": "true", "ENTIRE_GRAPH_SKIP_CORPUS": "1", "ENTIRE_GRAPH_CORPUS_REPLAYED_BY": "x"}, true, false},
	} {
		reason, fail := corpusSkip(c.race, func(k string) string { return c.env[k] })
		if (reason != "") != c.skip || fail != c.fail {
			t.Errorf("%s: skip=%v fail=%v, want skip=%v fail=%v", c.name, reason != "", fail, c.skip, c.fail)
		}
	}
}

// The CI replay check refuses a report that shows no replay, part of one, or
// one assembled from two runs, and accepts a complete one.
func TestCheckReplayReport(t *testing.T) {
	complete := func(counts ...int) string {
		var b strings.Builder
		for shard := 0; shard < corpusShards; shard++ {
			count := 10
			if shard < len(counts) {
				count = counts[shard]
			}
			fmt.Fprintf(&b, "TestCorpus%02d %d\n", shard, count)
		}
		return b.String()
	}
	if err := checkReplayReport(complete(), 160); err != nil {
		t.Fatalf("complete report refused: %v", err)
	}
	for name, c := range map[string]struct {
		report string
		want   int
	}{
		"empty":           {"", 160},
		"nothing run":     {complete(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0), 160},
		"short count":     {complete(9), 160},
		"missing shard":   {strings.Replace(complete(), "TestCorpus07 10\n", "", 1), 150},
		"duplicate shard": {complete() + "TestCorpus03 10\n", 170},
		"no fixtures":     {complete(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0), 0},
		"garbage":         {complete() + "nonsense\n", 160},
	} {
		if err := checkReplayReport(c.report, c.want); err == nil {
			t.Errorf("%s: report accepted", name)
		}
	}
}
