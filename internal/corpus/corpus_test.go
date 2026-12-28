package corpus_test

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"

	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/sem"
)

// Each fixture under testdata is an archive (see the corpus package). Beside
// it, NAME.golden records the graph's current output for it, and an optional
// NAME.gap says what in that output is known to be wrong. A golden is the
// reviewed baseline, not a statement that the output is right: when a change
// alters a fixture's output the test fails until the golden is regenerated
// and the difference reviewed. A change that closes a recorded gap removes
// the gap file in the same commit.
var (
	update = flag.Bool("update", false, "rewrite each fixture's golden file from current output")
	pack   = flag.String("pack", "", "pack every subdirectory of this directory into testdata/<pack-into>/<name>.fixture, then run as usual")
	packTo = flag.String("pack-into", "cases", "testdata subdirectory that -pack writes into")
)

// maxSectionLines bounds each section of a golden file. Fixtures that exercise
// size limits produce tens of thousands of records; past the bound the golden
// keeps a count and a digest of every line, so a change still fails the test.
const maxSectionLines = 500

// corpusShards is how many top-level tests the corpus is split into, so CI's
// native shard planner can spread it across runners (it places top-level
// tests, never subtests). TestCorpus00 to TestCorpus15 in shards_test.go each
// replay every corpusShards-th fixture. In a single go test process they
// run in parallel and share fixtureSlots.
const corpusShards = 16

var (
	packOnce   sync.Once
	engineOnce sync.Once
	engineErr  error
	// fixtureSlots bounds how many fixtures build at once across all shards.
	fixtureSlots = make(chan struct{}, fixtureConcurrency())
)

func runCorpusShard(t *testing.T, shard int) {
	skipCorpusReplay(t)
	t.Parallel()
	if *pack != "" {
		packOnce.Do(func() { packFixtures(t, *pack, filepath.Join("testdata", *packTo)) })
	}
	requireEngine(t)
	var replayed, assigned atomic.Int64
	// Runs once every fixture subtest of this shard has finished.
	t.Cleanup(func() { requireShardReplayed(t, replayed.Load(), assigned.Load()) })
	fixtures := listFixtures(t)
	calls := readCallCases(t, fixtures)
	for _, name := range shardFixtures(fixtures, shard) {
		assigned.Add(1)
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			fixtureSlots <- struct{}{}
			defer func() { <-fixtureSlots }()
			defer func() {
				if !t.Skipped() || unreplayable(t) {
					replayed.Add(1)
				}
			}()
			runFixture(t, name, calls[name])
		})
	}
}

// shardFixtures returns the fixtures shard replays: every corpusShards-th
// of the sorted list, starting at the shard's own index.
func shardFixtures(fixtures []string, shard int) []string {
	var out []string
	for i, name := range fixtures {
		if i%corpusShards == shard {
			out = append(out, name)
		}
	}
	return out
}

// skipCorpusReplay skips a corpus replay under -race, where it takes several
// times longer and checks output rather than concurrency, and when
// ENTIRE_GRAPH_SKIP_CORPUS=1 leaves the corpus to another run. The local
// gate replays it via test:local and the full gate via test. In CI (CI=true)
// a skip must name the job that replays the corpus instead in
// ENTIRE_GRAPH_CORPUS_REPLAYED_BY or the test fails.
func skipCorpusReplay(t *testing.T) {
	t.Helper()
	reason, fail := corpusSkip(raceEnabled, os.Getenv)
	switch {
	case fail:
		t.Fatalf("%s, but CI=true and ENTIRE_GRAPH_CORPUS_REPLAYED_BY names no job that replays the corpus instead; "+
			"set it in this job only if another required job runs the corpus", reason)
	case reason != "":
		t.Skip(reason)
	}
}

// corpusSkip decides whether a corpus replay is skipped, and whether that
// skip must fail instead (see skipCorpusReplay).
func corpusSkip(race bool, getenv func(string) string) (reason string, fail bool) {
	switch {
	case race:
		reason = "corpus replay skips under -race (check runs it via test:local and check:full via test)"
	case getenv("ENTIRE_GRAPH_SKIP_CORPUS") == "1":
		reason = "ENTIRE_GRAPH_SKIP_CORPUS=1"
	default:
		return "", false
	}
	if getenv("CI") == "true" && getenv("ENTIRE_GRAPH_CORPUS_REPLAYED_BY") == "" {
		return reason, true
	}
	if by := getenv("ENTIRE_GRAPH_CORPUS_REPLAYED_BY"); by != "" {
		reason += "; replayed by " + by
	}
	return reason, false
}

// requireShardReplayed is the in-test half of CI's replay guard (the other
// half is tools/ci-bench/windows-production/corpus_replay.py, which requires
// every shard to pass rather than skip): under CI=true a shard must have
// replayed every fixture assigned to it, counting those this platform cannot
// create as accounted for.
func requireShardReplayed(t *testing.T, replayed, assigned int64) {
	if err := shardReplayError(os.Getenv("CI") == "true", replayed, assigned); err != nil {
		t.Error(err)
	}
}

func shardReplayError(ci bool, replayed, assigned int64) error {
	if ci && (assigned == 0 || replayed != assigned) {
		return fmt.Errorf("replayed %d of the %d fixtures assigned to this shard", replayed, assigned)
	}
	return nil
}

// unreplayable reports a fixture skipped because this platform cannot create
// one of its file names (runFixture), which CI accepts.
func unreplayable(t *testing.T) bool {
	return t.Skipped() && runtime.GOOS == "windows"
}

// requireEngine builds one small known-good repository before any fixture
// runs. Without a working companion every fixture would fail to build, and
// -update would record that failure as each fixture's output; a companion
// that is present but cannot start, or exits at once, fails here instead.
func requireEngine(t *testing.T) {
	t.Helper()
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Fatal("set ENTIRE_GRAPH_RUST_BINARY to the absolute path of the standalone-graph companion (mise run build:rust builds it)")
	}
	engineOnce.Do(func() {
		// The reference output comes from the maintained Rust engine. The
		// shards run in parallel, so this is set once for the process rather
		// than with t.Setenv.
		if err := os.Setenv("ENTIRE_GRAPH_ENGINE", "rust"); err != nil {
			engineErr = err
			return
		}
		engineErr = probeEngine(t.TempDir())
	})
	if engineErr != nil {
		t.Fatalf("the Rust engine cannot build a one-file repository, so no fixture can be compared: %v", engineErr)
	}
}

func probeEngine(dir string) error {
	files := []corpus.File{{Path: "probe.py", Data: []byte("def probe():\n    return 1\n")}}
	if err := corpus.WriteDir(dir, files); err != nil {
		return err
	}
	if err := writeRepo(dir, files); err != nil {
		return err
	}
	snapshot, err := sem.BuildProviderSnapshotWithOptions(context.Background(), dir, "0.0.0-test", sem.ProviderSnapshotOptions{})
	if err != nil {
		return err
	}
	if len(snapshot.Symbols) != 1 || snapshot.Symbols[0].Name != "probe" {
		return fmt.Errorf("probe repository produced %d symbols, want the one function probe", len(snapshot.Symbols))
	}
	return nil
}

// TestCorpusInventory checks the corpus as delivered is complete. Every
// check is derived from the directory itself, so no stored total has to be
// rewritten by each change that adds a fixture (two such changes would both
// write the same total and merge into a wrong one): every fixture has its
// golden, and listFixtures fails on a golden, gap or calls file without its
// fixture; every name in aliases.txt is an alias of a stored fixture; and the
// shards that shards_test.go declares together replay every stored fixture,
// each exactly once, so none is silently left out of the replay.
func TestCorpusInventory(t *testing.T) {
	fixtures := listFixtures(t)
	if len(fixtures) == 0 {
		t.Fatal("non-vacuity: no fixtures under testdata")
	}
	src, err := os.ReadFile("shards_test.go")
	if err != nil {
		t.Fatal(err)
	}
	shards, err := parseShards(src)
	if err != nil {
		t.Fatalf("shards_test.go: %v", err)
	}
	hasGolden := func(name string) bool {
		_, err := os.Stat(filepath.Join("testdata", filepath.FromSlash(name)+".golden"))
		if err != nil && !os.IsNotExist(err) {
			t.Fatal(err)
		}
		return err == nil
	}
	// -update writes the goldens of new fixtures while this runs.
	if *update {
		hasGolden = nil
	}
	for _, problem := range inventoryProblems(fixtures, readAliases(t), hasGolden, shards) {
		t.Error(problem)
	}
}

// TestCorpusInventoryNamesEachProblem feeds the inventory checks a broken
// corpus, one fault at a time, and requires each to be reported by name.
func TestCorpusInventoryNamesEachProblem(t *testing.T) {
	fixtures := []string{"cases/a", "cases/b", "cases/c"}
	all := func(string) bool { return true }
	shards := make([]int, corpusShards)
	for i := range shards {
		shards[i] = i
	}
	if got := inventoryProblems(fixtures, map[string]string{"cases/d": "cases/a"}, all, shards); len(got) != 0 {
		t.Fatalf("a whole corpus reported %q", got)
	}
	for _, tc := range []struct {
		name      string
		aliases   map[string]string
		hasGolden func(string) bool
		shards    []int
		want      string
	}{
		{"fixture without a golden", nil, func(n string) bool { return n != "cases/b" }, shards,
			"testdata/cases/b.fixture has no golden testdata/cases/b.golden"},
		{"alias naming a missing fixture", map[string]string{"cases/d": "cases/gone"}, all, shards,
			"alias cases/d names cases/gone, which is not a stored fixture"},
		{"alias that is stored too", map[string]string{"cases/a": "cases/b"}, all, shards,
			"alias cases/a is also stored as a fixture"},
		{"fixture in no shard", nil, all, shards[:2],
			"testdata/cases/c.fixture is replayed by 0 of the shards"},
		{"fixture in two shards", nil, all, append([]int{0}, shards...),
			"testdata/cases/a.fixture is replayed by 2 of the shards"},
	} {
		got := strings.Join(inventoryProblems(fixtures, tc.aliases, tc.hasGolden, tc.shards), "\n")
		if !strings.Contains(got, tc.want) {
			t.Errorf("%s: reported %q, want %q", tc.name, got, tc.want)
		}
	}

	dir := t.TempDir()
	for _, name := range []string{"cases/a.fixture", "cases/a.golden", "cases/b.golden", "cases/c.gap", "cases/d.calls", "aliases.txt"} {
		path := filepath.Join(dir, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, nil, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	listed, orphans, err := listFixturesIn(dir)
	if err != nil {
		t.Fatal(err)
	}
	want := []string{
		"testdata/cases/b.golden has no fixture testdata/cases/b.fixture",
		"testdata/cases/c.gap has no fixture testdata/cases/c.fixture",
		"testdata/cases/d.calls has no fixture testdata/cases/d.fixture",
	}
	if !slices.Equal(listed, []string{"cases/a"}) || !slices.Equal(orphans, want) {
		t.Errorf("listed %q with orphans %q, want [cases/a] with %q", listed, orphans, want)
	}

	src := []byte("package corpus_test\n\nimport \"testing\"\n\nfunc TestCorpus00(t *testing.T) { runCorpusShard(t, 0) }\nfunc TestCorpus01(t *testing.T) { runCorpusShard(t, 1) }\nfunc helper(t *testing.T) { runCorpusShard(t, 7) }\n")
	if got, err := parseShards(src); err != nil || !slices.Equal(got, []int{0, 1}) {
		t.Errorf("parseShards read %v, %v; want [0 1] (helper is not a corpus shard test)", got, err)
	}
}

// inventoryProblems lists what keeps the fixtures from being a whole corpus:
// an alias that is stored too or names no stored fixture, a fixture without
// a golden (when hasGolden is not nil), and a fixture the shards do not
// replay exactly once. Each names its fixture.
func inventoryProblems(fixtures []string, aliases map[string]string, hasGolden func(string) bool, shards []int) []string {
	var problems []string
	stored := map[string]bool{}
	for _, name := range fixtures {
		stored[name] = true
	}
	names := make([]string, 0, len(aliases))
	for alias := range aliases {
		names = append(names, alias)
	}
	sort.Strings(names)
	for _, alias := range names {
		if stored[alias] {
			problems = append(problems, fmt.Sprintf("alias %s is also stored as a fixture", alias))
		}
		if target := aliases[alias]; !stored[target] {
			problems = append(problems, fmt.Sprintf("alias %s names %s, which is not a stored fixture", alias, target))
		}
	}
	replays := map[string]int{}
	for _, shard := range shards {
		for _, name := range shardFixtures(fixtures, shard) {
			replays[name]++
		}
	}
	for _, name := range fixtures {
		if hasGolden != nil && !hasGolden(name) {
			problems = append(problems, fmt.Sprintf("testdata/%s.fixture has no golden testdata/%s.golden; record it with -update", name, name))
		}
		if n := replays[name]; n != 1 {
			problems = append(problems, fmt.Sprintf("testdata/%s.fixture is replayed by %d of the shards %v declared in shards_test.go, want exactly one", name, n, shards))
		}
	}
	return problems
}

// parseShards returns the shard of each top-level TestCorpusNN function in
// the source of shards_test.go, read from its syntax tree: the constant
// argument of the runCorpusShard call in its body.
func parseShards(src []byte) ([]int, error) {
	file, err := parser.ParseFile(token.NewFileSet(), "shards_test.go", src, 0)
	if err != nil {
		return nil, err
	}
	var shards []int
	for _, decl := range file.Decls {
		fn, ok := decl.(*ast.FuncDecl)
		if !ok || fn.Recv != nil || fn.Body == nil || !strings.HasPrefix(fn.Name.Name, "TestCorpus") {
			continue
		}
		ast.Inspect(fn.Body, func(n ast.Node) bool {
			call, ok := n.(*ast.CallExpr)
			if !ok || err != nil {
				return err == nil
			}
			if id, ok := call.Fun.(*ast.Ident); !ok || id.Name != "runCorpusShard" || len(call.Args) != 2 {
				return true
			}
			lit, ok := call.Args[1].(*ast.BasicLit)
			if !ok || lit.Kind != token.INT {
				err = fmt.Errorf("%s passes runCorpusShard a shard that is not a constant", fn.Name.Name)
				return false
			}
			shard, convErr := strconv.Atoi(lit.Value)
			if convErr != nil {
				err = fmt.Errorf("%s: %w", fn.Name.Name, convErr)
				return false
			}
			shards = append(shards, shard)
			return true
		})
		if err != nil {
			return nil, err
		}
	}
	return shards, nil
}

// TestStoredFixturesAreDistinct keeps one archive per distinct content: an
// identical fixture is recorded in aliases.txt instead, so it is neither
// replayed twice nor able to disagree with its twin about a known gap.
func TestStoredFixturesAreDistinct(t *testing.T) {
	seen := map[[32]byte]string{}
	for _, name := range listFixtures(t) {
		data, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".fixture"))
		if err != nil {
			t.Fatal(err)
		}
		sum := sha256.Sum256(data)
		if other, ok := seen[sum]; ok {
			t.Errorf("testdata/%s.fixture is identical to testdata/%s.fixture; record it in aliases.txt instead", name, other)
		}
		seen[sum] = name
	}
}

// readAliases parses testdata/aliases.txt: "<alias> <stored name>" per line.
func readAliases(t *testing.T) map[string]string {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("testdata", "aliases.txt"))
	if err != nil {
		t.Fatal(err)
	}
	aliases := map[string]string{}
	for i, line := range strings.Split(string(data), "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		fields := strings.Fields(line)
		if len(fields) != 2 {
			t.Fatalf("testdata/aliases.txt:%d: want \"<alias> <stored fixture>\", got %q", i+1, line)
		}
		if _, dup := aliases[fields[0]]; dup {
			t.Fatalf("testdata/aliases.txt:%d: %s listed twice", i+1, fields[0])
		}
		aliases[fields[0]] = fields[1]
	}
	return aliases
}

// listFixtures returns every fixture under testdata by its slash-separated
// name without extension, and fails on a golden, gap or calls file without
// one.
func listFixtures(t *testing.T) []string {
	t.Helper()
	fixtures, orphans, err := listFixturesIn("testdata")
	if err != nil {
		t.Fatal(err)
	}
	for _, orphan := range orphans {
		t.Error(orphan)
	}
	return fixtures
}

// listFixturesIn returns the sorted fixtures under dir, and a problem for
// each golden, gap or calls file whose fixture is missing.
func listFixturesIn(dir string) (fixtures, orphans []string, err error) {
	others := map[string]string{}
	err = filepath.WalkDir(dir, func(path string, d os.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		rel, err := filepath.Rel(dir, path)
		if err != nil {
			return err
		}
		rel = filepath.ToSlash(rel)
		ext := filepath.Ext(rel)
		name := strings.TrimSuffix(rel, ext)
		switch ext {
		case ".fixture":
			fixtures = append(fixtures, name)
		case ".golden", ".gap", ".calls":
			others[rel] = name
		default:
			if rel != "README.md" && rel != "aliases.txt" {
				return fmt.Errorf("unexpected file testdata/%s", rel)
			}
		}
		return nil
	})
	if err != nil {
		return nil, nil, err
	}
	known := map[string]bool{}
	for _, name := range fixtures {
		known[name] = true
	}
	for rel, name := range others {
		if !known[name] {
			orphans = append(orphans, fmt.Sprintf("testdata/%s has no fixture testdata/%s.fixture", rel, name))
		}
	}
	sort.Strings(fixtures)
	sort.Strings(orphans)
	return fixtures, orphans, nil
}

func runFixture(t *testing.T, name string, calls callCase) {
	data, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".fixture"))
	if err != nil {
		t.Fatal(err)
	}
	files, err := corpus.Parse(data)
	if err != nil {
		t.Fatalf("testdata/%s.fixture: %v", name, err)
	}
	if runtime.GOOS == "windows" && !allWindowsSafe(files) {
		t.Skip("Windows cannot create one of the fixture's file names")
	}
	got := buildFixtureWithCalls(t, files, plainPath(files), name, calls)

	goldenPath := filepath.Join("testdata", filepath.FromSlash(name)+".golden")
	if *update {
		if err := os.WriteFile(goldenPath, []byte(got), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	want, err := os.ReadFile(goldenPath)
	if err != nil {
		t.Fatalf("read golden (run with -update to create it): %v", err)
	}
	if got != string(want) && plainPath(files) && buildFixture(t, files, false) == string(want) {
		t.Fatalf("testdata/%s.fixture: the plain-directory replay differs from the golden but the Git path matches it.\n"+
			"This is the harness, not the graph: the provider's working-tree walk now treats this fixture differently\n"+
			"from a commit (see plainPath and corpus.PlainEligible).\n%s", name, lineDiff(string(want), got))
	}
	if got != string(want) {
		gap := ""
		if note, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".gap")); err == nil {
			gap = "\nThis fixture has a recorded known gap; if the change closes it, delete the .gap file:\n" + string(note)
		}
		t.Fatalf("output for testdata/%s.fixture differs from its golden file.\n"+
			"Review the difference (a records digest that differs alone means a field not spelled out line by line changed,\n"+
			"such as a relation's reason or evidence); if it is intended, run\n\tgo test ./internal/corpus -run 'TestCorpus[0-9]+/%s$' -update\n%s\n%s",
			name, name, gap, lineDiff(string(want), got))
	}
}

// fullGitPath, when ENTIRE_GRAPH_CORPUS_GIT_PATH=1, replays every fixture
// through the committed-tree Git path, the output the goldens record. Without
// it most fixtures take the plain-directory path (see plainPath); -update
// always records on the Git path.
var fullGitPath = os.Getenv("ENTIRE_GRAPH_CORPUS_GIT_PATH") == "1"

// plainPath reports whether a fixture is replayed from a plain directory, with
// no repository: the provider then builds the working tree after three Git
// probes that fail at once, instead of nine Git commands over a commit, and
// the build costs essentially one companion start. It gives output identical
// to the Git path except for the worktree marker warning, which buildFixture
// drops (TestPlainPathMatchesGitPath). Two kinds of fixture stay on the Git
// path because the walk of an untracked tree differs from a commit: those
// with .gitignore or .gitattributes files, and those with a directory the
// walk skips when it is not tracked (isAmbiguousVendoredDirName and
// isInstalledDependencyDirName in internal/sem/provider.go).
func plainPath(files []corpus.File) bool {
	return !fullGitPath && !*update && !tempInsideRepository() && corpus.PlainEligible(files)
}

var (
	tempRepoOnce sync.Once
	tempInRepo   bool
)

// tempInsideRepository reports whether the temporary directory lies inside a
// Git working tree or repository. A plain-directory fixture there would be
// read as part of that repository, under its ignore rules (the provider
// strips GIT_CEILING_DIRECTORIES), so every fixture then takes the Git path,
// whose repository is the fixture's own.
func tempInsideRepository() bool {
	tempRepoOnce.Do(func() {
		dir, err := filepath.EvalSymlinks(os.TempDir())
		if err != nil {
			tempInRepo = true
			return
		}
		for {
			if _, err := os.Lstat(filepath.Join(dir, ".git")); err == nil {
				tempInRepo = true
				return
			}
			parent := filepath.Dir(dir)
			if parent == dir {
				return
			}
			dir = parent
		}
	})
	return tempInRepo
}

// buildFixture writes the fixture's files into a fresh directory, builds its
// snapshot through the chosen path and renders it.
func buildFixture(t *testing.T, files []corpus.File, plain bool) string {
	t.Helper()
	return buildFixtureWithCalls(t, files, plain, "", callCase{})
}

// Scala has no per-local USES_TYPE or variable ID in a snapshot. Compare
// only unique evidence for the same short name. A factory's return belongs
// to its declaration, not the caller. Inherited calls name the base owner.
func checkScalaReceiverTypes(t *testing.T, snapshot sem.ProviderSnapshot) {
	t.Helper()
	symbols := make(map[string]*sem.SymbolRecord)
	for i := range snapshot.Symbols {
		s := &snapshot.Symbols[i]
		if s.Language == "Scala" {
			symbols[s.ID] = s
		}
	}
	if len(symbols) == 0 {
		return
	}
	type reference struct{ source, name, kind string }
	types := make(map[reference]string)
	record := func(key reference, id string) {
		if prev, ok := types[key]; ok && prev != id {
			types[key] = "" // The snapshot cannot distinguish these receivers.
		} else {
			types[key] = id
		}
	}
	for _, r := range snapshot.Relations {
		ty := symbols[r.ToID]
		if ty == nil {
			continue
		}
		switch r.Type {
		case "USES_TYPE", "PARAM_TYPE", "CONSTRUCTS":
			record(reference{r.FromID, ty.Name, r.Type}, ty.ID)
		case "CALLS":
			// A chain's detail omits the selector. Only a unique call target
			// for this caller and method name identifies the factory.
			record(reference{r.FromID, ty.Name, r.Type}, ty.ID)
		case "RETURNS_TYPE":
			record(reference{r.FromID, "", r.Type}, ty.ID)
		}
	}
	for _, r := range snapshot.Relations {
		method, caller := symbols[r.ToID], symbols[r.FromID]
		if r.Type != "CALLS" || method == nil || caller == nil {
			continue
		}
		owner := symbols[method.ContainerID]
		if owner == nil {
			continue
		}
		key := reference{caller.ID, owner.Name, "USES_TYPE"}
		switch r.Reason {
		case "method call resolved via typed parameter receiver":
			if types[key] == "" {
				key.kind = "PARAM_TYPE"
			}
		case "method call resolved via inferred receiver type", "method call resolved via chained constructor type":
			key.kind = "CONSTRUCTS"
		case "method call resolved via returned receiver type":
			if len(r.Evidence) != 1 {
				continue
			}
			factory, _, ok := strings.Cut(r.Evidence[0].Detail, "().")
			if !ok {
				continue
			}
			target := types[reference{caller.ID, factory, "CALLS"}]
			if target == "" {
				continue
			}
			key = reference{target, "", "RETURNS_TYPE"}
		default:
			continue
		}
		if want := symbols[types[key]]; want != nil && want.Name == owner.Name && want.ID != owner.ID {
			t.Errorf("%s calls %s but %s names %s", r.FromID, method.ID, key.kind, want.ID)
		}
	}
}

func buildFixtureWithCalls(t *testing.T, files []corpus.File, plain bool, name string, calls callCase) string {
	t.Helper()
	// The directory name becomes the repository key; keep it fixed so output
	// does not depend on the temporary directory.
	dir := filepath.Join(t.TempDir(), "fixture")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := corpus.WriteDir(dir, files); err != nil {
		t.Fatal(err)
	}
	if !plain {
		commitFixture(t, dir, files)
	}
	// A build that fails is output too: some fixtures exercise inputs the
	// provider refuses as a whole.
	snapshot, err := sem.BuildProviderSnapshotWithOptions(t.Context(), dir, "0.0.0-test", sem.ProviderSnapshotOptions{Worktree: plain})
	if err != nil {
		if calls.want != nil || !fixtureRefusal(err) {
			t.Fatalf("build failed for a reason that is not the fixture's own input, so there is no output to compare: %v", err)
		}
		return "error " + newCleaner(dir).quote(err.Error()) + "\n"
	}
	checkScalaReceiverTypes(t, snapshot)
	if plain {
		// The marker says the harness chose the working-tree path; it is not
		// output of the fixture.
		kept := snapshot.Header.Warnings[:0]
		for _, w := range snapshot.Header.Warnings {
			if w.Code != "W_WORKTREE_SNAPSHOT" {
				kept = append(kept, w)
			}
		}
		snapshot.Header.Warnings = kept
	}
	checkSimpleKotlinParameterCalls(t, snapshot)
	calls.check(t, name, snapshot)
	return render(snapshot, newCleaner(dir))
}

var kotlinParameter = regexp.MustCompile(`^\s*(\w+)\s*:\s*(\w+)\??\s*$`)

// checkSimpleKotlinParameterCalls checks direct calls on name: Type or
// name: Type? parameters in live Kotlin snapshots, even during -update.
// USES_TYPE belongs to a whole signature. Match a unique simple type and
// the call site's receiver, skipping ambiguous, generic, qualified and
// defaulted parameters. Inherited methods can have a different owner.
//
// Locals have no signature edge and a factory's return edge belongs to
// the factory. cases/kotlin-typed-receiver.calls checks those sites and
// the return type explicitly. Other languages have separate scope rules.
func checkSimpleKotlinParameterCalls(t *testing.T, snapshot sem.ProviderSnapshot) {
	t.Helper()
	symbols := make(map[string]*sem.SymbolRecord)
	for i := range snapshot.Symbols {
		s := &snapshot.Symbols[i]
		if s.Language == "Kotlin" {
			symbols[s.ID] = s
		}
	}
	if len(symbols) == 0 {
		return
	}
	type key struct{ caller, name string }
	uses := make(map[key]string)
	for _, edge := range snapshot.Relations {
		if ty := symbols[edge.ToID]; edge.Type == "USES_TYPE" && ty != nil {
			k := key{edge.FromID, ty.Name}
			if id, seen := uses[k]; seen && id != ty.ID {
				uses[k] = "" // The spelling alone cannot distinguish these types.
			} else {
				uses[k] = ty.ID
			}
		}
	}
	for _, edge := range snapshot.Relations {
		if edge.Type != "CALLS" || edge.Reason != "method call resolved via typed parameter receiver" {
			continue
		}
		caller, method := symbols[edge.FromID], symbols[edge.ToID]
		if caller == nil || method == nil {
			continue
		}
		_, params, _ := strings.Cut(caller.Signature, "(")
		params, _, _ = strings.Cut(params, ")")
		for part := range strings.SplitSeq(params, ",") {
			param := kotlinParameter.FindStringSubmatch(part)
			if param == nil {
				continue
			}
			want := uses[key{caller.ID, param[2]}]
			if want == "" || method.ContainerID == want {
				continue
			}
			for _, site := range edge.Evidence {
				if site.Kind == "call_site" && site.Detail == param[1]+"."+method.Name {
					t.Errorf("%s: %s calls %s but USES_TYPE names %s", caller.ID, site.Detail, method.ID, want)
				}
			}
		}
	}
}

// commitFixture commits the fixture's files as the single commit of a new
// repository in dir, as `git init && git add -A && git commit` would, and
// starts a Git process only where Git's own rules decide the outcome. A
// fixture without ignore or attributes files is written directly. One with
// only .gitignore files asks Git once which files those rules leave, then
// writes exactly those. One with .gitattributes (none today) is committed by
// Git, since attributes can rewrite content. TestWriteRepoMatchesGit checks
// the first two give the tree Git commits.
func commitFixture(t *testing.T, dir string, files []corpus.File) {
	t.Helper()
	switch {
	case !corpus.NeedsGit(files):
	case !corpus.HasFile(files, ".gitattributes"):
		if err := initRepo(filepath.Join(dir, ".git")); err != nil {
			t.Fatal(err)
		}
		kept := map[string]bool{}
		for _, name := range strings.Split(git(t, dir, "ls-files", "-z", "--others", "--exclude-standard"), "\x00") {
			kept[name] = true
		}
		var committed []corpus.File
		for _, file := range files {
			if kept[file.Path] {
				committed = append(committed, file)
			}
		}
		files = committed
	default:
		git(t, dir, "init", "-q", ".")
		git(t, dir, "add", "-A")
		git(t, dir, "commit", "-q", "--allow-empty", "-m", "fixture")
		return
	}
	if err := writeRepo(dir, files); err != nil {
		t.Fatal(err)
	}
}

// fixtureRefusal reports whether a failed build is the provider refusing the
// fixture's own input as a whole, which is output worth recording. Anything
// else (a companion that cannot start or crashes, a Git failure) fails the
// test rather than becoming a golden.
func fixtureRefusal(err error) bool {
	return strings.HasPrefix(err.Error(), "read ignore file ")
}

func git(t *testing.T, dir string, args ...string) string {
	t.Helper()
	// No user configuration may decide what is committed: the per-user
	// excludes and attributes files apply even with GIT_CONFIG_GLOBAL set to
	// nothing, so name none.
	cmd := exec.Command("git", append([]string{"-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", "-c", "core.excludesFile=" + os.DevNull, "-c", "core.attributesFile=" + os.DevNull}, args...)...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_CONFIG_GLOBAL="+os.DevNull, "GIT_CONFIG_NOSYSTEM=1",
		"GIT_AUTHOR_DATE=2000-01-01T00:00:00Z", "GIT_COMMITTER_DATE=2000-01-01T00:00:00Z")
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %s: %v\n%s", strings.Join(args, " "), err, out)
	}
	return strings.TrimSpace(string(out))
}

// render reduces a snapshot to the behaviour a fixture exercises: totals,
// warnings and partial failures, the files the graph saw, external endpoints,
// every symbol and every relation, one line each. Repository identity, hashes
// and timing are left out. A closing digest covers every wire field of those
// records, including the ones not spelled out on a line (relation reasons and
// evidence, for example), so a change to any of them fails too.
func render(s sem.ProviderSnapshot, c cleaner) string {
	prefix := s.Header.RepoKey + ":"
	id := func(v string) string { return strings.TrimPrefix(v, prefix) }
	clean := c.quote
	var b strings.Builder
	st := s.Header.Stats
	fmt.Fprintf(&b, "stats files=%d parsed=%d symbols=%d relations=%d partial_failures=%d completeness=%s\n",
		st.Files, st.ParsedFiles, st.Symbols, st.Relations, st.PartialFailures, st.CompletenessLevel)
	tiers := make([]string, 0, len(s.Header.LanguageTiers))
	for language, tier := range s.Header.LanguageTiers {
		tiers = append(tiers, language+"="+tier)
	}
	sort.Strings(tiers)
	fmt.Fprintf(&b, "languages %s\n", strings.Join(tiers, " "))

	var lines []string
	for _, w := range s.Header.Warnings {
		lines = append(lines, fmt.Sprintf("warning %s %s %s", w.Code, clean(w.FilePath), clean(w.Detail)))
	}
	section(&b, "warnings", lines)
	lines = lines[:0]
	for _, f := range s.Header.PartialFailures {
		lines = append(lines, fmt.Sprintf("failure %s %s %s %s", f.Code, clean(f.FilePath), f.Language, clean(f.Detail)))
	}
	section(&b, "failures", lines)
	lines = lines[:0]
	for _, f := range s.Files {
		lines = append(lines, fmt.Sprintf("file %s %s", clean(f.Path), f.Language))
	}
	section(&b, "files", lines)
	lines = lines[:0]
	for _, e := range s.Externals {
		lines = append(lines, fmt.Sprintf("external %s %s %s", id(e.ID), e.Kind, clean(e.Value)))
	}
	section(&b, "externals", lines)
	lines = lines[:0]
	for _, sym := range s.Symbols {
		line := fmt.Sprintf("symbol %s %d-%d %s", id(sym.ID), sym.StartLine, sym.EndLine, clean(sym.Signature))
		if sym.QualifiedName != sym.Name {
			line += " qualified " + clean(sym.QualifiedName)
		}
		if sym.ContainerID != "" {
			line += " in " + id(sym.ContainerID)
		}
		if len(sym.Aliases) > 0 {
			line += " aliases " + clean(strings.Join(sym.Aliases, ","))
		}
		lines = append(lines, line)
	}
	section(&b, "symbols", lines)
	lines = lines[:0]
	for _, r := range s.Relations {
		lines = append(lines, fmt.Sprintf("%s %s -> %s %s %s %s/%s", r.Type, id(r.FromID), id(r.ToID), r.Resolution,
			strconv.FormatFloat(r.Confidence, 'g', -1, 64), r.RelationScope, r.TargetKind))
	}
	section(&b, "relations", lines)
	fmt.Fprintf(&b, "records sha256 %s\n", recordsDigest(s, c))
	return b.String()
}

// recordsDigest hashes the JSON of every file, external, symbol and relation
// record, with the fixture directory replaced wherever it appears.
func recordsDigest(s sem.ProviderSnapshot, c cleaner) string {
	digest := sha256.New()
	add := func(record any) {
		data, err := json.Marshal(record)
		if err != nil {
			panic(err)
		}
		digest.Write([]byte(c.replace(string(data))))
		digest.Write([]byte{'\n'})
	}
	for _, r := range s.Files {
		add(r)
	}
	for _, r := range s.Externals {
		add(r)
	}
	for _, r := range s.Symbols {
		add(r)
	}
	for _, r := range s.Relations {
		add(r)
	}
	return hex.EncodeToString(digest.Sum(nil))
}

// cleaner replaces every spelling of the fixture's temporary directory.
type cleaner []string

func newCleaner(dir string) cleaner {
	roots := []string{dir}
	if resolved, err := filepath.EvalSymlinks(dir); err == nil && resolved != dir {
		roots = append(roots, resolved)
	}
	for _, root := range roots {
		if slashed := filepath.ToSlash(root); slashed != root {
			roots = append(roots, slashed)
		}
	}
	// Messages may quote the path, doubling a Windows path's backslashes.
	for _, root := range roots {
		if quoted := strings.Trim(strconv.Quote(root), `"`); quoted != root {
			roots = append(roots, quoted)
		}
	}
	// Longest first, so a resolved path is not half-replaced by its suffix.
	sort.Slice(roots, func(i, j int) bool { return len(roots[i]) > len(roots[j]) })
	return roots
}

// quote returns v Go-quoted, with the fixture directory written <repo>.
func (c cleaner) quote(v string) string {
	return strconv.Quote(c.replace(v))
}

// replace writes the fixture directory as <repo>.
func (c cleaner) replace(v string) string {
	for _, root := range c {
		v = strings.ReplaceAll(v, root, "<repo>")
	}
	if filepath.Separator == '\\' {
		// Goldens spell a path below the fixture root the Unix way.
		v = strings.NewReplacer(`<repo>\\`, "<repo>/", `<repo>\`, "<repo>/").Replace(v)
	}
	return v
}

func section(b *strings.Builder, name string, lines []string) {
	if len(lines) <= maxSectionLines {
		for _, line := range lines {
			b.WriteString(line)
			b.WriteByte('\n')
		}
		return
	}
	for _, line := range lines[:maxSectionLines] {
		b.WriteString(line)
		b.WriteByte('\n')
	}
	digest := sha256.New()
	for _, line := range lines {
		digest.Write([]byte(line))
		digest.Write([]byte{'\n'})
	}
	fmt.Fprintf(b, "... %d more %s; sha256 of all %d lines %s\n", len(lines)-maxSectionLines, name, len(lines),
		hex.EncodeToString(digest.Sum(nil)))
}

// lineDiff lists the lines only one side has, in order, capped for the log.
func lineDiff(want, got string) string {
	count := func(text string) map[string]int {
		m := map[string]int{}
		for _, line := range strings.Split(text, "\n") {
			m[line]++
		}
		return m
	}
	wantCount, gotCount := count(want), count(got)
	var out []string
	for _, line := range strings.Split(want, "\n") {
		if gotCount[line] > 0 {
			gotCount[line]--
			continue
		}
		out = append(out, "- "+line)
	}
	for _, line := range strings.Split(got, "\n") {
		if wantCount[line] > 0 {
			wantCount[line]--
			continue
		}
		out = append(out, "+ "+line)
	}
	if len(out) > 80 {
		out = append(out[:80], fmt.Sprintf("... %d more differing lines", len(out)-80))
	}
	return strings.Join(out, "\n")
}

func allWindowsSafe(files []corpus.File) bool {
	for _, file := range files {
		if !windowsSafe(file.Path) {
			return false
		}
	}
	return true
}

// windowsSafe reports whether Windows can create a file at this
// slash-separated path.
func windowsSafe(path string) bool {
	for _, part := range strings.Split(path, "/") {
		if strings.ContainsAny(part, `<>:"|?*\`) || strings.HasSuffix(part, " ") || strings.HasSuffix(part, ".") {
			return false
		}
		for _, r := range part {
			if r < 32 {
				return false
			}
		}
		base := strings.ToUpper(strings.SplitN(part, ".", 2)[0])
		switch base {
		case "CON", "PRN", "AUX", "NUL",
			"COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
			"LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9":
			return false
		}
	}
	return true
}

func packFixtures(t *testing.T, src, dst string) {
	t.Helper()
	entries, err := os.ReadDir(src)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(dst, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		files, err := corpus.ReadDir(filepath.Join(src, entry.Name()))
		if err != nil {
			t.Fatal(err)
		}
		data, err := corpus.Format(files)
		if err != nil {
			t.Fatalf("%s: %v", entry.Name(), err)
		}
		if err := os.WriteFile(filepath.Join(dst, entry.Name()+".fixture"), data, 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

// fixtureConcurrency is one build per core, up to eight. A build is mostly
// process starts (the provider's Git calls and the companion), and past eight
// at once they only contend. Measured on a 32-core Mac at load average 22 to
// 28 without -race, the corpus took 146 s with 8 builds at once, 243 s with 16
// and 337 s with 32; with -race, 362 to 578 s with 8 and 734 s with 32.
func fixtureConcurrency() int {
	return min(max(runtime.GOMAXPROCS(0), 1), 8)
}
