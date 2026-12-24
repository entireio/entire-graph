package corpus_test

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strconv"
	"strings"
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

func TestCorpus(t *testing.T) {
	if *pack != "" {
		packFixtures(t, *pack, filepath.Join("testdata", *packTo))
	}
	// Without the companion every fixture would fail to build, and -update
	// would record that failure as each fixture's output.
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Fatal("set ENTIRE_GRAPH_RUST_BINARY to the absolute path of the standalone-graph companion (mise run build:rust builds it)")
	}
	fixtures := listFixtures(t)
	if len(fixtures) < 1800 {
		t.Fatalf("found %d fixtures under testdata, want the whole corpus of at least 1800", len(fixtures))
	}
	// The reference output comes from the maintained Rust engine.
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	// Every fixture starts a few Git processes and a companion. More of them
	// at once than the provider's own worker bound only adds contention.
	slots := make(chan struct{}, min(runtime.GOMAXPROCS(0), 8))
	for _, name := range fixtures {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			slots <- struct{}{}
			defer func() { <-slots }()
			runFixture(t, name)
		})
	}
}

// listFixtures returns every fixture under testdata by its slash-separated
// name without extension, and fails on a golden or gap file without one.
func listFixtures(t *testing.T) []string {
	t.Helper()
	var fixtures []string
	others := map[string]string{}
	err := filepath.WalkDir("testdata", func(path string, d os.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		rel, err := filepath.Rel("testdata", path)
		if err != nil {
			return err
		}
		rel = filepath.ToSlash(rel)
		ext := filepath.Ext(rel)
		name := strings.TrimSuffix(rel, ext)
		switch ext {
		case ".fixture":
			fixtures = append(fixtures, name)
		case ".golden", ".gap":
			others[rel] = name
		default:
			if rel != "README.md" {
				return fmt.Errorf("unexpected file testdata/%s", rel)
			}
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	known := map[string]bool{}
	for _, name := range fixtures {
		known[name] = true
	}
	for rel, name := range others {
		if !known[name] {
			t.Errorf("testdata/%s has no fixture testdata/%s.fixture", rel, name)
		}
	}
	sort.Strings(fixtures)
	return fixtures
}

func runFixture(t *testing.T, name string) {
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
	// The directory name becomes the repository key; keep it fixed so output
	// does not depend on the temporary directory.
	dir := filepath.Join(t.TempDir(), "fixture")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := corpus.WriteDir(dir, files); err != nil {
		t.Fatal(err)
	}
	commitFixture(t, dir, files)

	// A build that fails is output too: some fixtures exercise inputs the
	// provider refuses as a whole.
	var got string
	snapshot, err := sem.BuildProviderSnapshotWithOptions(t.Context(), dir, "0.0.0-test", sem.ProviderSnapshotOptions{})
	if err != nil {
		if engineFailure(err) {
			t.Fatalf("the Rust engine is unavailable, so there is no output to compare: %v", err)
		}
		got = "error " + newCleaner(dir).quote(err.Error()) + "\n"
	} else {
		got = render(snapshot, newCleaner(dir))
	}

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
	if got != string(want) {
		gap := ""
		if note, err := os.ReadFile(filepath.Join("testdata", filepath.FromSlash(name)+".gap")); err == nil {
			gap = "\nThis fixture has a recorded known gap; if the change closes it, delete the .gap file:\n" + string(note)
		}
		t.Fatalf("output for testdata/%s.fixture differs from its golden file.\n"+
			"Review the difference (a records digest that differs alone means a field not spelled out line by line changed,\n"+
			"such as a relation's reason or evidence); if it is intended, run\n\tgo test ./internal/corpus -run 'TestCorpus/%s$' -update\n%s\n%s",
			name, name, gap, lineDiff(string(want), got))
	}
}

// commitFixture commits the fixture's files as the single commit of a new
// repository in dir. A fixture with its own ignore or attributes rules is
// committed by Git, so those rules decide what the tree holds; any other is
// written directly, to the same tree (TestWriteRepoMatchesGit).
func commitFixture(t *testing.T, dir string, files []corpus.File) {
	t.Helper()
	if !needsGit(files) {
		if err := writeRepo(dir, files); err != nil {
			t.Fatal(err)
		}
		return
	}
	git(t, dir, "init", "-q", ".")
	git(t, dir, "add", "-A")
	git(t, dir, "commit", "-q", "--allow-empty", "-m", "fixture")
}

// engineFailure reports whether a build failed because the engine itself
// could not be started, which says nothing about the fixture.
func engineFailure(err error) bool {
	msg := err.Error()
	return strings.Contains(msg, "Rust graph engine") || strings.Contains(msg, "ENTIRE_GRAPH_RUST_BINARY")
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
