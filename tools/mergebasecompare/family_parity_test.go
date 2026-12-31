//go:build darwin || linux

package main

import (
	"bytes"
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/cli"
	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/identity"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

var (
	parity = flag.String("family-parity", "", "write the ordered fixture parity report here")
	jobs   = flag.Int("family-jobs", 6, "number of isolated parity workers (1–6)")
	subset = flag.String("family-fixtures", "", "comma-separated fixture names for a focused replay")
	worker = flag.Int("family-worker", -1, "internal parity worker number")
)

func TestMain(m *testing.M) {
	sem.SetCompanionDigestForTest(testenv.CompanionDigest)
	os.Exit(testenv.Run(m.Run, true))
}

type parityResult struct {
	EditedPath            string `json:",omitempty"`
	Fixture, Route, State string
	Production, Selected  int
	Refused               bool
	Difference            string `json:",omitempty"`
}

func registry() map[string]string {
	families := map[string]string{}
	for line := range strings.Lines(identity.FamilyManifest()) {
		family, languages, _ := strings.Cut(strings.TrimSpace(line), "|")
		for lang := range strings.SplitSeq(languages, ",") {
			families[lang] = family
		}
	}
	return families
}

// Route selection is process-wide. Each worker runs the public CLI serially,
// pinning only the immutable companion digest. Every fixture and each of its
// routes gets an independent cache, retained only through the one-file edit.
func TestFamilyParity(t *testing.T) {
	if *parity == "" {
		t.Skip("dedicated family parity job")
	}
	if *jobs < 1 || *jobs > 6 {
		t.Fatal("family-jobs must be in 1..6")
	}
	if _, err := identity.FamilyRoute("all"); err != nil {
		t.Fatal(err)
	}
	inputs, err := loadFixtures("../..")
	if err != nil {
		t.Fatal(err)
	}
	// Several families (including Blood, QML and Rattle) live only in
	// the language matrix. Preserve each directory as its own repository.
	matrix := filepath.Join("..", "..", "internal", "sem", "testdata", "langmatrix")
	entries, err := os.ReadDir(matrix)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		files, err := corpus.ReadDir(filepath.Join(matrix, entry.Name()))
		if err != nil {
			t.Fatal(err)
		}
		if len(files) == 0 {
			t.Fatalf("empty language fixture %s", entry.Name())
		}
		inputs["langmatrix/"+entry.Name()] = files
	}
	fixtures := corpusUnion(nil, inputs)
	if *subset != "" {
		fixtures = nil
		for name := range strings.SplitSeq(*subset, ",") {
			files, ok := inputs[name]
			if !ok {
				t.Fatalf("unknown fixture %q", name)
			}
			fixtures = append(fixtures, fixture{name, files})
		}
	}
	families := registry()
	if *worker >= 0 {
		parityWorker(t, shardOf(fixtures, *worker, *jobs), families)
		return
	}
	work, cleanup, err := scratchDir("")
	if err != nil {
		t.Fatal(err)
	}
	defer cleanup()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	var wg sync.WaitGroup
	for i := range *jobs {
		wg.Go(func() {
			cmd := exec.CommandContext(t.Context(), exe, "-test.run=^TestFamilyParity$", "-test.timeout=0",
				"-family-parity="+work, "-family-jobs="+strconv.Itoa(*jobs), "-family-worker="+strconv.Itoa(i), "-family-fixtures="+*subset)
			cmd.Env = append(os.Environ(), "ENTIRE_GRAPH_TEST_PIN=1")
			cmd.Stdout, cmd.Stderr = os.Stderr, os.Stderr
			if err := cmd.Run(); err != nil {
				t.Errorf("worker %d: %v", i, err)
			}
		})
	}
	wg.Wait()

	var results []parityResult
	for i := range *jobs {
		data, err := os.ReadFile(filepath.Join(work, strconv.Itoa(i)+".json"))
		if err != nil {
			t.Fatal(err)
		}
		var rows []parityResult
		if err = json.Unmarshal(data, &rows); err != nil {
			t.Fatal(err)
		}
		results = append(results, rows...)
	}
	saveResults(t, *parity, results)
	type total struct{ Fixtures, Records, Differences, Refusals int }
	totals := map[string]total{}
	for _, r := range results {
		s := totals[r.Route]
		if r.State == "full" {
			s.Fixtures++
		}
		s.Records += r.Production
		if r.Refused {
			s.Refusals++
		}
		if r.Difference != "" {
			s.Differences++
			t.Errorf("%s %s %s: %s", r.Fixture, r.Route, r.State, r.Difference)
		}
		totals[r.Route] = s
	}
	if totals["all"].Fixtures != len(fixtures) {
		t.Fatal("incomplete fixture replay")
	}
	if *subset == "" {
		for _, family := range families {
			if totals[family].Fixtures == 0 {
				t.Fatalf("no fixtures exercised %s", family)
			}
		}
	}
	body, _ := json.MarshalIndent(totals, "", "  ")
	t.Logf("Ordered comparisons (mixed fixtures count in each selected family):\n%s", body)
}

func saveResults(t *testing.T, path string, results []parityResult) {
	t.Helper()
	data, err := json.Marshal(results)
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(path, data, 0600); err != nil {
		t.Fatal(err)
	}
}

func parityWorker(t *testing.T, fixtures []fixture, families map[string]string) {
	core := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if !filepath.IsAbs(core) || testenv.CompanionDigest(core) == nil {
		t.Fatal("supply ENTIRE_GRAPH_RUST_BINARY as an absolute path")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	t.Setenv("ENTIRE_GRAPH_SEARCH_STORE", "0")
	t.Setenv("ENTIRE_PLUGIN_DATA_DIR", t.TempDir())
	sem.SetBuildVersion("dev")
	// A stale host that ignores the switch cannot certify equivalence.
	t.Setenv("ENTIRE_GRAPH_NEXT", "invalid-route")
	dir := t.TempDir()
	if err := corpus.WriteDir(dir, []corpus.File{{Path: "guard.py", Data: []byte("pass\n")}}); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	err := cli.Run(t.Context(), cli.Options{Version: "dev", Env: cli.EnvFromOS(), Stdout: &out, Stderr: &out}, []string{"snapshot", "--repo", dir, "--worktree", "--no-cache", "--format", "ndjson"})
	if err == nil || !strings.Contains(err.Error(), `ENTIRE_GRAPH_NEXT: unknown graph family "invalid-route"`) {
		t.Fatalf("unverified route selection: %v", err)
	}
	var rows []parityResult
	for i, f := range fixtures {
		if i%5 == 0 {
			fmt.Fprintf(os.Stderr, "worker %d: %d/%d\n", *worker, i, len(fixtures))
		}
		t.Run(f.Name, func(t *testing.T) {
			rows = append(rows, parityFixture(t, f, families)...)
		})
	}
	saveResults(t, filepath.Join(*parity, strconv.Itoa(*worker)+".json"), rows)
}

func parityFixture(t *testing.T, f fixture, families map[string]string) []parityResult {
	root, err := os.MkdirTemp(*parity, "case-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(root)
	dir := filepath.Join(root, fixtureName)
	if err := corpus.WriteDir(dir, f.Files); err != nil {
		t.Fatal(err)
	}
	if err := commitFixture(dir); err != nil {
		t.Fatal(err)
	}
	var rows []parityResult
	routes := []string{"all"}
	var edit string
	for _, state := range []string{"full", "fast", "syntax-only", "edited-full", "edited-fast", "edited-syntax-only"} {
		if state == "edited-full" {
			if edit == "" { // Nothing tracked to edit.
				break
			}
			path := filepath.Join(dir, filepath.FromSlash(edit))
			data, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			if err = os.WriteFile(path, append(data, '\n'), 0600); err != nil {
				t.Fatal(err)
			}
			cmd := exec.Command("git", "--literal-pathspecs", "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
				"-c", "commit.gpgsign=false", "commit", "-qm", "edit", "--", edit)
			cmd.Dir = dir
			if out, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("%s: edit: %v %s", f.Name, err, out)
			}
		}
		baseline := paritySnapshot(t, dir, f.Name, "off", state)
		if state == "full" {
			editable := map[string]bool{}
			for _, source := range f.Files {
				editable[source.Path] = true
			}
			var fallback string
			for line := range bytes.Lines(baseline.fresh) {
				if baseline.refused {
					break
				}
				var file struct {
					Kind           string `json:"record_type"`
					Path, Language string
				}
				if err := json.Unmarshal(line, &file); err != nil {
					t.Fatalf("%s: invalid row: %v", f.Name, err)
				}
				if file.Kind != "file" {
					continue
				}
				family := families[file.Language]
				if family != "" && !slices.Contains(routes, family) {
					routes = append(routes, family)
				}
				if editable[file.Path] {
					if fallback == "" {
						fallback = file.Path
					}
					if edit == "" && family != "" {
						edit = file.Path
					}
				}
			}
			if edit == "" {
				edit = fallback
			}
			if edit == "" && len(f.Files) > 0 {
				// An empty visible inventory may still have tracked policy inputs.
				cmd := exec.Command("git", "ls-files", "-z")
				cmd.Dir = dir
				list, err := cmd.Output()
				if err != nil {
					t.Fatal(err)
				}
				for p := range strings.SplitSeq(string(list), "\x00") {
					if editable[p] {
						edit = p
						if p != ".graphignore" {
							break
						}
					}
				}
			}
		}
		for _, route := range routes {
			selected := paritySnapshot(t, dir, f.Name, route, state)
			add := func(label string, a, b []byte) {
				r := parityResult{Fixture: f.Name, Route: route, State: label, Refused: baseline.refused}
				if strings.HasPrefix(state, "edited-") {
					r.EditedPath = edit
				}
				if !baseline.refused {
					r.Production = bytes.Count(a, []byte("\n"))
				}
				if !selected.refused {
					r.Selected = bytes.Count(b, []byte("\n"))
				}
				if !bytes.Equal(a, b) {
					r.Difference = orderedDifference(a, b)
				}
				if strings.HasSuffix(label, "-index") {
					if !bytes.Equal(a, baseline.fresh) {
						r.Difference += " off index differs from fresh: " + orderedDifference(baseline.fresh, a)
					}
					if !bytes.Equal(b, selected.fresh) {
						r.Difference += " selected index differs from fresh: " + orderedDifference(selected.fresh, b)
					}
				}
				if r.Difference != "" {
					fmt.Fprintf(os.Stderr, "%s %s %s: %s\n", f.Name, route, label, r.Difference)
				}
				rows = append(rows, r)
			}
			add(state, baseline.fresh, selected.fresh)
			if baseline.warm != nil || selected.warm != nil {
				add(state+"-index", baseline.warm, selected.warm)
			}
		}
	}
	return rows
}

type replay struct {
	fresh, warm []byte
	refused     bool
}

func paritySnapshot(t *testing.T, dir, name, route, state string) replay {
	profile := strings.TrimPrefix(state, "edited-")
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Minute)
	defer cancel()
	if route != "all" && route != "off" {
		lock, err := lockSnapshot(ctx, filepath.Join(*parity, route+".lock"))
		if err != nil {
			t.Fatal(err)
		}
		defer lock.Close()
	}
	if err := os.Setenv("ENTIRE_GRAPH_NEXT", route); err != nil {
		t.Fatal(err)
	}
	common := []string{"--repo", dir, "--profile", profile, "--cache-dir", filepath.Join(filepath.Dir(dir), route, profile)}
	run := func(args ...string) ([]byte, string, error) {
		var out, log bytes.Buffer
		err := cli.Run(ctx, cli.Options{Version: "dev", Env: cli.EnvFromOS(), Stdout: &out, Stderr: &log}, append(args, common...))
		return out.Bytes(), log.String(), err
	}
	data, log, err := run("snapshot", "--format", "ndjson", "--no-cache")
	if err != nil {
		if len(data) == 0 && strings.HasPrefix(err.Error(), "read ignore file ") {
			if code := cli.ExitCode(err); code != cli.ExitError {
				t.Fatalf("%s %s %s: unexpected refusal exit code %d: %v", name, route, state, code, err)
			}
			// Compare both diagnostic channels byte-for-byte, including where
			// progress output ends and the host's terminal error begins.
			return replay{fresh: []byte(fmt.Sprintf("%d:%s%s", len(log), log, err)), refused: true}
		}
		t.Fatalf("%s %s %s: %v %s", name, route, state, err, log)
	}
	if !completeSnapshot(data) {
		t.Fatalf("%s %s %s: incomplete snapshot", name, route, state)
	}
	r := replay{fresh: data}
	if _, log, err = run("index", "--head", "--format", "json"); err != nil {
		t.Fatalf("%s %s %s index: %v %s", name, route, state, err, log)
	}
	r.warm, log, err = run("snapshot", "--format", "ndjson", "--progress")
	if err != nil || !strings.Contains(log, "phase=cache-hit source=index") {
		t.Fatalf("%s %s %s index replay: %v %s", name, route, state, err, log)
	}
	return r
}
