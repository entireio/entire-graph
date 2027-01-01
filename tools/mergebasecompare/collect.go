package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/entireio/entire-graph/internal/corpus"
)

// Profiles are compared in this order.
var profiles = []string{"syntax-only", "fast", "full"}

// fixtureName is the directory every fixture is written to, so that the
// repository key ("local/fixture") does not depend on the temporary path.
const fixtureName = "fixture"

// shardResult is what one collect run writes and report reads.
type shardResult struct {
	Version  int      `json:"version"`
	Shard    int      `json:"shard"`
	Shards   int      `json:"shards"`
	Total    int      `json:"fixtures_total"`
	Fixtures int      `json:"fixtures"`
	Profiles []string `json:"profiles"`
	Base     string   `json:"base"`
	Head     string   `json:"head"`
	// Compared counts the records of the merge base and the head over every
	// fixture and profile of the shard.
	BaseRecords int      `json:"base_records"`
	HeadRecords int      `json:"head_records"`
	Seconds     float64  `json:"seconds"`
	Changes     []change `json:"changes"`
}

const resultVersion = 1

// fixture is one input of the corpus, named as the corpus harness names it
// ("cases/<name>", "corpus/case-NNNN") or "sem/<dir>" for the provider
// fixtures under internal/sem/testdata/fixtures.
type fixture struct {
	Name  string
	Files []corpus.File
}

// loadFixtures lists the fixtures below a source tree. A missing corpus
// directory is an error: both trees must hold the corpus.
func loadFixtures(root string) (map[string][]corpus.File, error) {
	out := map[string][]corpus.File{}
	testdata := filepath.Join(root, "internal", "corpus", "testdata")
	for _, group := range []string{"cases", "corpus"} {
		matches, err := filepath.Glob(filepath.Join(testdata, group, "*.fixture"))
		if err != nil {
			return nil, err
		}
		if group == "corpus" && len(matches) == 0 {
			return nil, fmt.Errorf("no fixtures under %s", filepath.Join(testdata, group))
		}
		for _, path := range matches {
			data, err := os.ReadFile(path)
			if err != nil {
				return nil, err
			}
			files, err := corpus.Parse(data)
			if err != nil {
				return nil, fmt.Errorf("%s: %w", path, err)
			}
			out[group+"/"+strings.TrimSuffix(filepath.Base(path), ".fixture")] = files
		}
	}
	semFixtures := filepath.Join(root, "internal", "sem", "testdata", "fixtures")
	entries, err := os.ReadDir(semFixtures)
	if err != nil && !os.IsNotExist(err) {
		return nil, err
	}
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		files, err := corpus.ReadDir(filepath.Join(semFixtures, entry.Name()))
		if err != nil {
			return nil, err
		}
		out["sem/"+entry.Name()] = files
	}
	return out, nil
}

// corpusUnion is the fixture set both builds replay: every fixture of the
// head, plus every fixture the merge base has and the head no longer has (so
// that deleting a fixture cannot hide what it recorded). Where both have a
// fixture, the head's files are used for both builds: the comparison is of
// the builds on one input, never of two inputs.
func corpusUnion(base, head map[string][]corpus.File) []fixture {
	var out []fixture
	for name, files := range head {
		out = append(out, fixture{Name: name, Files: files})
	}
	for name, files := range base {
		if _, ok := head[name]; !ok {
			out = append(out, fixture{Name: name, Files: files})
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out
}

// shardOf picks every n-th fixture of the sorted union, starting at i.
func shardOf(all []fixture, i, n int) []fixture {
	var out []fixture
	for k, f := range all {
		if k%n == i {
			out = append(out, f)
		}
	}
	return out
}

// snapshotter builds one snapshot of a fixture directory.
type snapshotter interface {
	snapshot(ctx context.Context, dir, profile string, plain bool, worker int) ([]byte, string, error)
}

// build is one `entire-graph` host and its Rust companion.
type build struct {
	Label string
	Graph string
	Core  string
	Next  string
	// Data is a directory of its own for this build's caches, so that the
	// two builds never read each other's cache entries.
	Data string
}

// snapshot runs `entire-graph snapshot` and returns its stdout. A non-zero
// exit is output, not an error: some fixtures exercise input the provider
// refuses as a whole. The returned refusal text names the exit status and
// the last line of stderr with the fixture directory written <repo>.
func (b build) snapshot(ctx context.Context, dir, profile string, plain bool, worker int) ([]byte, string, error) {
	args := []string{"snapshot", "--repo", dir, "--format", "ndjson", "--profile", profile}
	if b.Next != "" {
		args = append(args, "--no-cache")
	}
	if plain {
		args = append(args, "--worktree")
	}
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	cmd := exec.CommandContext(ctx, b.Graph, args...)
	cmd.Dir = dir
	cmd.Env = append(filteredEnv(),
		"ENTIRE_GRAPH_RUST_BINARY="+b.Core,
		"ENTIRE_GRAPH_NEXT="+b.Next,
		"ENTIRE_PLUGIN_DATA_DIR="+filepath.Join(b.Data, strconv.Itoa(worker)),
		"ENTIRE_GRAPH_SEARCH_STORE=0",
		"GIT_CONFIG_GLOBAL="+os.DevNull,
		"GIT_CONFIG_SYSTEM="+os.DevNull,
	)
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	err := cmd.Run()
	if ctx.Err() != nil {
		return nil, "", fmt.Errorf("%s build: snapshot --profile %s timed out", b.Label, profile)
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) {
		return stdout.Bytes(), fmt.Sprintf("exit %d: %s", exit.ExitCode(), lastLine(strings.ReplaceAll(stderr.String(), dir, "<repo>"))), nil
	}
	if err != nil {
		return nil, "", fmt.Errorf("%s build: %w", b.Label, err)
	}
	return stdout.Bytes(), "", nil
}

// filteredEnv drops the variables the comparison sets for each build, and
// those that would select another engine or cache for one side only.
func filteredEnv() []string {
	var out []string
	for _, kv := range os.Environ() {
		name, _, _ := strings.Cut(kv, "=")
		switch name {
		case "ENTIRE_GRAPH_NEXT", "ENTIRE_GRAPH_RUST_BINARY", "ENTIRE_PLUGIN_DATA_DIR", "ENTIRE_GRAPH_SEARCH_STORE",
			"ENTIRE_GRAPH_ENGINE", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_DIR", "GIT_WORK_TREE":
			continue
		}
		out = append(out, kv)
	}
	return out
}

func lastLine(s string) string {
	lines := strings.Split(strings.TrimSpace(s), "\n")
	return strings.TrimSpace(lines[len(lines)-1])
}

// collectOptions configures one collect run.
type collectOptions struct {
	Base, Head snapshotter
	BaseCache  *baselineCache
	BaseLabel  string
	HeadLabel  string
	Fixtures   []fixture
	Total      int
	Shard      int
	Shards     int
	Jobs       int
	Work       string
	Ordered    bool
	// Progress, when set, is called after each fixture with the number
	// compared so far. Calls are serialised under collect's lock, one at a
	// time and with done increasing, so the callback may keep unguarded state.
	Progress     func(done, total int)
	gitCommitter func(dir string) error
}

// collect replays every fixture of the shard through both builds in every
// profile and returns the differences.
func collect(ctx context.Context, opt collectOptions) (shardResult, error) {
	start := time.Now()
	res := shardResult{Version: resultVersion, Shard: opt.Shard, Shards: opt.Shards, Total: opt.Total,
		Fixtures: len(opt.Fixtures), Profiles: profiles, Base: opt.BaseLabel, Head: opt.HeadLabel, Changes: []change{}}
	commit := opt.gitCommitter
	if commit == nil {
		commit = commitFixture
	}
	jobs := opt.Jobs
	if jobs < 1 {
		jobs = 1
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	var (
		mu       sync.Mutex
		firstErr error
		done     int
		next     atomic.Int64
		wg       sync.WaitGroup
	)
	fail := func(err error) {
		mu.Lock()
		if firstErr == nil {
			firstErr = err
			cancel()
		}
		mu.Unlock()
	}
	for w := 0; w < jobs; w++ {
		wg.Add(1)
		go func(worker int) {
			defer wg.Done()
			for {
				k := int(next.Add(1)) - 1
				if k >= len(opt.Fixtures) || ctx.Err() != nil {
					return
				}
				f := opt.Fixtures[k]
				changes, baseN, headN, err := compareFixture(ctx, opt, f, k, worker, commit)
				if err != nil {
					fail(fmt.Errorf("fixture %s: %w", f.Name, err))
					return
				}
				mu.Lock()
				res.Changes = append(res.Changes, changes...)
				res.BaseRecords += baseN
				res.HeadRecords += headN
				done++
				if opt.Progress != nil {
					opt.Progress(done, len(opt.Fixtures))
				}
				mu.Unlock()
			}
		}(w)
	}
	wg.Wait()
	if firstErr != nil {
		return res, firstErr
	}
	sortChanges(res.Changes)
	res.Seconds = time.Since(start).Seconds()
	return res, nil
}

// compareFixture writes one fixture, builds it with both builds in every
// profile and diffs the records.
func compareFixture(ctx context.Context, opt collectOptions, f fixture, index, worker int, commit func(string) error) ([]change, int, int, error) {
	root := filepath.Join(opt.Work, strconv.Itoa(index))
	dir := filepath.Join(root, fixtureName)
	defer os.RemoveAll(root)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return nil, 0, 0, err
	}
	if err := corpus.WriteDir(dir, f.Files); err != nil {
		return nil, 0, 0, err
	}
	plain := corpus.PlainEligible(f.Files)
	if !plain {
		if err := commit(dir); err != nil {
			return nil, 0, 0, fmt.Errorf("commit: %w", err)
		}
	}
	baseline := opt.Base
	if opt.BaseCache != nil {
		key, err := fixtureKey(ctx, f, dir, plain)
		if err != nil {
			return nil, 0, 0, err
		}
		baseline = cachedBaseline{opt.Base, opt.BaseCache, key}
	}
	if opt.Ordered {
		return compareOrdered(ctx, opt, f.Name, dir, plain, worker)
	}
	var changes []change
	baseN, headN := 0, 0
	for _, profile := range profiles {
		base, err := snapshotRecords(ctx, baseline, dir, profile, plain, worker)
		if err != nil {
			return nil, 0, 0, err
		}
		head, err := snapshotRecords(ctx, opt.Head, dir, profile, plain, worker)
		if err != nil {
			return nil, 0, 0, err
		}
		baseN += len(base)
		headN += len(head)
		changes = append(changes, diffRecords(f.Name, profile, base, head)...)
	}
	return changes, baseN, headN, nil
}

func snapshotRecords(ctx context.Context, s snapshotter, dir, profile string, plain bool, worker int) ([]record, error) {
	out, refusal, err := s.snapshot(ctx, dir, profile, plain, worker)
	if err != nil {
		return nil, err
	}
	if refusal != "" {
		return []record{{Kind: "error", Key: "error", Language: "-", Type: "error", Value: refusal}}, nil
	}
	recs, err := parseRecords(out)
	if err != nil {
		return nil, fmt.Errorf("profile %s: %w", profile, err)
	}
	return recs, nil
}

// commitFixture commits the directory as the single commit of a new
// repository, as the corpus harness does for fixtures whose committed tree
// differs from the plain directory.
func commitFixture(dir string) error {
	for _, args := range [][]string{
		{"init", "-q", "."},
		{"add", "-A"},
		{"commit", "-q", "--allow-empty", "-m", "fixture"},
	} {
		full := append([]string{"-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
			"-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", "-c", "core.excludesFile=" + os.DevNull,
			"-c", "core.attributesFile=" + os.DevNull, "-c", "init.defaultBranch=main"}, args...)
		cmd := exec.Command("git", full...)
		cmd.Dir = dir
		cmd.Env = append(filteredEnv(), "GIT_CONFIG_GLOBAL="+os.DevNull, "GIT_CONFIG_SYSTEM="+os.DevNull)
		if out, err := cmd.CombinedOutput(); err != nil {
			return fmt.Errorf("git %s: %v: %s", strings.Join(args, " "), err, out)
		}
	}
	return nil
}

// insideRepository reports whether dir lies inside a Git working tree or
// repository. A plain fixture there would be read as part of that repository.
func insideRepository(dir string) bool {
	dir, err := filepath.EvalSymlinks(dir)
	if err != nil {
		return true
	}
	for {
		if _, err := os.Lstat(filepath.Join(dir, ".git")); err == nil {
			return true
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return false
		}
		dir = parent
	}
}

// probe requires a build to give a complete snapshot of a one-file fixture,
// so that a broken binary is never read as every fixture's output.
func probe(ctx context.Context, s snapshotter, label, work string) error {
	dir := filepath.Join(work, "probe-"+label, fixtureName)
	defer os.RemoveAll(filepath.Dir(dir))
	if err := corpus.WriteDir(dir, []corpus.File{{Path: "m.py", Data: []byte("def a():\n    return b()\n\ndef b():\n    return 2\n")}}); err != nil {
		return err
	}
	for _, profile := range profiles {
		recs, err := snapshotRecords(ctx, s, dir, profile, true, 0)
		if err != nil {
			return fmt.Errorf("probe of the %s build: %w", label, err)
		}
		symbols := 0
		for _, r := range recs {
			if r.Kind == "error" {
				return fmt.Errorf("probe of the %s build, profile %s: %s", label, profile, r.Value)
			}
			if r.Kind == "symbol" {
				symbols++
			}
		}
		if symbols != 2 {
			return fmt.Errorf("probe of the %s build, profile %s: %d symbols, want 2", label, profile, symbols)
		}
	}
	return nil
}

// scratchDir creates the scratch directory work, or a new temporary
// directory when work is empty, and returns its absolute path and a cleanup
// that removes it if it was created here. It refuses a directory inside a
// Git repository. That refusal is a host guard and is untested by decision;
// README.md ("The comparison runs on Linux and macOS ...") states what the
// local task supports.
func scratchDir(work string) (string, func(), error) {
	cleanup := func() {}
	if work == "" {
		var err error
		if work, err = os.MkdirTemp("", "mergebasecompare-"); err != nil {
			return "", cleanup, err
		}
		dir := work
		cleanup = func() { os.RemoveAll(dir) }
	} else if err := os.MkdirAll(work, 0o755); err != nil {
		return "", cleanup, err
	}
	if a, err := filepath.Abs(work); err == nil {
		work = a
	}
	if insideRepository(work) {
		cleanup()
		return "", func() {}, fmt.Errorf("scratch directory %s lies inside a Git repository; fixtures there would be read as part of it; set TMPDIR outside any Git repository (or pass --work to mergebasecompare)", work)
	}
	return work, cleanup, nil
}

// errWindows refuses the comparison on Windows before any fixture is
// written: the step that writes each fixture to disk cannot create some of
// the corpus's file names there. The local script has already built both
// trees by then. CI runs the comparison on Linux. Like the scratchDir
// refusal, this is a host guard and is untested by decision; README.md
// states what the local task supports.
var errWindows = errors.New("the step that writes each corpus fixture to disk cannot create some of its file names on Windows; run the comparison on Linux or macOS (CI runs it on Linux)")

// collectFlags are shared by collect and run.
type collectFlags struct {
	baseGraph, baseCore, headGraph, headCore *string
	baseSrc, headSrc, baseLabel, headLabel   *string
	jobs                                     *int
	work, baseCache                          *string
}

func addCollectFlags(fs *flag.FlagSet) collectFlags {
	return collectFlags{
		baseCache: fs.String("base-cache", "", "private local baseline snapshot directory for these build inputs (default disabled)"),
		baseGraph: fs.String("base-graph", "", "entire-graph host built from the merge base"),
		baseCore:  fs.String("base-core", "", "standalone-graph companion built from the merge base"),
		headGraph: fs.String("head-graph", "", "entire-graph host built from the head"),
		headCore:  fs.String("head-core", "", "standalone-graph companion built from the head"),
		baseSrc:   fs.String("base-src", "", "source tree of the merge base (for its fixtures)"),
		headSrc:   fs.String("head-src", "", "source tree of the head (for its fixtures)"),
		baseLabel: fs.String("base-label", "base", "name of the merge base in the summary (its commit)"),
		headLabel: fs.String("head-label", "head", "name of the head in the summary (its commit)"),
		jobs:      fs.Int("jobs", runtime.NumCPU(), "fixtures compared at once"),
		work:      fs.String("work", "", "scratch directory outside any Git repository (default: a new temporary directory)"),
	}
}

func (c collectFlags) collect(ctx context.Context, shard, shards int) (shardResult, error) {
	if runtime.GOOS == "windows" {
		return shardResult{}, errWindows
	}
	for name, v := range map[string]string{"--base-graph": *c.baseGraph, "--base-core": *c.baseCore,
		"--head-graph": *c.headGraph, "--head-core": *c.headCore, "--base-src": *c.baseSrc, "--head-src": *c.headSrc} {
		if v == "" {
			return shardResult{}, fmt.Errorf("%s is required", name)
		}
	}
	abs := func(p string) string {
		a, err := filepath.Abs(p)
		if err != nil {
			return p
		}
		return a
	}
	work, cleanup, err := scratchDir(*c.work)
	if err != nil {
		return shardResult{}, err
	}
	defer cleanup()
	base := build{Label: "merge base", Graph: abs(*c.baseGraph), Core: abs(*c.baseCore), Data: filepath.Join(work, "data-base")}
	head := build{Label: "head", Graph: abs(*c.headGraph), Core: abs(*c.headCore), Data: filepath.Join(work, "data-head")}
	for _, b := range []build{base, head} {
		if err := probe(ctx, b, strings.ReplaceAll(b.Label, " ", "-"), work); err != nil {
			return shardResult{}, err
		}
	}
	var cache *baselineCache
	if c.baseCache != nil && *c.baseCache != "" {
		cache, err = newBaselineCache(*c.baseCache, base)
		if err != nil {
			return shardResult{}, err
		}
		defer func() {
			fmt.Fprintf(os.Stderr, "baseline snapshots: %d hits, %d misses\n", cache.hits.Load(), cache.misses.Load())
		}()
	}
	baseFixtures, err := loadFixtures(*c.baseSrc)
	if err != nil {
		return shardResult{}, fmt.Errorf("merge-base fixtures: %w", err)
	}
	headFixtures, err := loadFixtures(*c.headSrc)
	if err != nil {
		return shardResult{}, fmt.Errorf("head fixtures: %w", err)
	}
	all := corpusUnion(baseFixtures, headFixtures)
	mine := shardOf(all, shard, shards)
	last := time.Now()
	return collect(ctx, collectOptions{
		Base: base, Head: head, BaseCache: cache, BaseLabel: *c.baseLabel, HeadLabel: *c.headLabel,
		Fixtures: mine, Total: len(all), Shard: shard, Shards: shards, Jobs: *c.jobs,
		Work: filepath.Join(work, "fixtures"),
		// collect serialises Progress calls, so last needs no lock.
		Progress: func(done, total int) {
			if done == total || time.Since(last) > 15*time.Second {
				last = time.Now()
				fmt.Fprintf(os.Stderr, "compared %d/%d fixtures\n", done, total)
			}
		},
	})
}

func parseShard(s string) (int, int, error) {
	i, n, ok := strings.Cut(s, "/")
	shard, err1 := strconv.Atoi(i)
	shards, err2 := strconv.Atoi(n)
	if !ok || err1 != nil || err2 != nil || shards < 1 || shard < 0 || shard >= shards {
		return 0, 0, fmt.Errorf("--shard %q: want I/N with 0 <= I < N", s)
	}
	return shard, shards, nil
}

func collectCommand(args []string) error {
	fs := flag.NewFlagSet("collect", flag.ContinueOnError)
	c := addCollectFlags(fs)
	shardFlag := fs.String("shard", "0/1", "this run's share of the corpus, I/N")
	out := fs.String("out", "", "file to write the shard result to")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if *out == "" {
		return errors.New("--out is required")
	}
	shard, shards, err := parseShard(*shardFlag)
	if err != nil {
		return err
	}
	res, err := c.collect(context.Background(), shard, shards)
	if err != nil {
		return err
	}
	data, err := json.MarshalIndent(res, "", " ")
	if err != nil {
		return err
	}
	fmt.Fprintf(os.Stderr, "shard %d/%d: %d fixtures, %d differences, %.1fs\n", shard, shards, res.Fixtures, len(res.Changes), res.Seconds)
	return os.WriteFile(*out, append(data, '\n'), 0o644)
}
