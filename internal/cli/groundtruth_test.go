package cli

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/entireio/entire-graph/internal/groundtruth"
)

// groundTruthRepo commits every ground-truth fixture into one repository, so
// decoys and same-named functions of one fixture are in reach of the others.
func groundTruthRepo(t *testing.T) (string, map[groundtruth.Language]groundtruth.Layered) {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Ground Truth")
	git(t, repo, "config", "user.email", "groundtruth@example.invalid")
	layered := map[groundtruth.Language]groundtruth.Layered{}
	files := map[string]string{}
	for _, lang := range groundtruth.Languages {
		l := groundtruth.GenerateLayered(groundtruth.Seed, lang)
		layered[lang] = l
		maps.Copy(files, l.Files)
	}
	for _, s := range groundtruth.CallShapes() {
		maps.Copy(files, s.Files)
	}
	for _, path := range slices.Sorted(maps.Keys(files)) {
		write(t, repo, path, files[path])
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "ground truth")
	return repo, layered
}

// groundTruthGraph is the engine's answer for the fixture repository:
// IMPORTS between files and CALLS between symbols, both as fixture endpoints.
type groundTruthGraph struct {
	imports, calls []groundtruth.Edge
	symbols        map[string]bool
}

// unknownSymbols reports edge endpoints the engine has no symbol for, so a
// must-not edge cannot pass merely because its endpoint was never parsed.
func (g groundTruthGraph) unknownSymbols(edges []groundtruth.Edge) []string {
	var out []string
	for _, e := range edges {
		for _, s := range []string{e.From, e.To} {
			if !g.symbols[s] && !slices.Contains(out, "unknown symbol "+s) {
				out = append(out, "unknown symbol "+s)
			}
		}
	}
	slices.Sort(out)
	return out
}

// runGroundTruth runs one command against the fixture repository. It is safe
// to call from several goroutines; callers select the engine beforehand.
func runGroundTruth(ctx context.Context, repo, dataDir string, args ...string) ([]byte, error) {
	var out, diagnostics bytes.Buffer
	err := Run(ctx, Options{
		Version: "groundtruth-test",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: dataDir},
		Stdout:  &out,
		Stderr:  &diagnostics,
	}, args)
	if err != nil {
		return nil, fmt.Errorf("%v: %w\n%s", args, err, diagnostics.Bytes())
	}
	return out.Bytes(), nil
}

func loadGroundTruthGraph(t *testing.T, repo, dataDir string) groundTruthGraph {
	t.Helper()
	t.Setenv("ENTIRE_GRAPH_ENGINE", "")
	out, err := runGroundTruth(t.Context(), repo, dataDir, "snapshot", "--format", "ndjson", "--profile", "full")
	if err != nil {
		t.Fatal(err)
	}
	files := map[string]string{}
	symbols := map[string]string{}
	var relations []struct{ from, to, kind string }
	scanner := bufio.NewScanner(bytes.NewReader(out))
	scanner.Buffer(make([]byte, 0, 1<<20), 1<<26)
	for scanner.Scan() {
		var record struct {
			RecordType    string `json:"record_type"`
			ID            string `json:"id"`
			Path          string `json:"path"`
			FilePath      string `json:"file_path"`
			QualifiedName string `json:"qualified_name"`
			FromID        string `json:"from_id"`
			ToID          string `json:"to_id"`
			Type          string `json:"type"`
		}
		if err := json.Unmarshal(scanner.Bytes(), &record); err != nil {
			t.Fatalf("snapshot record %q: %v", scanner.Bytes(), err)
		}
		switch record.RecordType {
		case "file":
			files[record.ID] = record.Path
		case "symbol":
			symbols[record.ID] = groundtruth.Symbol(record.FilePath, record.QualifiedName)
		case "relation":
			if record.Type == "IMPORTS" || record.Type == "CALLS" {
				relations = append(relations, struct{ from, to, kind string }{record.FromID, record.ToID, record.Type})
			}
		}
	}
	if err := scanner.Err(); err != nil {
		t.Fatal(err)
	}
	g := groundTruthGraph{symbols: map[string]bool{}}
	for _, s := range symbols {
		g.symbols[s] = true
	}
	for _, r := range relations {
		switch r.kind {
		case "IMPORTS":
			from, okFrom := files[r.from]
			to, okTo := files[r.to]
			if okFrom && okTo {
				g.imports = append(g.imports, groundtruth.Edge{From: from, To: to})
			}
		case "CALLS":
			from, okFrom := symbols[r.from]
			to, okTo := symbols[r.to]
			if okFrom && okTo {
				g.calls = append(g.calls, groundtruth.Edge{From: from, To: to})
			}
		}
	}
	return g
}

// edgesFrom keeps the edges whose source is one of the given endpoints.
func edgesFrom(edges []groundtruth.Edge, from func(string) bool) []groundtruth.Edge {
	var out []groundtruth.Edge
	for _, e := range edges {
		if from(e.From) {
			out = append(out, e)
		}
	}
	return out
}

func requireGroundTruth(t *testing.T, fixture string, differences []string) {
	t.Helper()
	gaps, err := groundtruth.Gaps()
	if err != nil {
		t.Fatal(err)
	}
	for _, problem := range groundtruth.Score(fixture, differences, gaps) {
		t.Error(problem)
	}
}

// TestGroundTruthLayered scores the engine on generated layered module graphs
// whose every module defines the same function names. The expected answers
// come from the generator's edge list: the import edges between modules, the
// call edges between their functions, and for each module the exact set of
// modules that depend on it, which impact --depth all must report as the
// transitive callers of its run.
func TestGroundTruthLayered(t *testing.T) {
	repo, layered := groundTruthRepo(t)
	dataDir := t.TempDir()
	graph := loadGroundTruthGraph(t, repo, dataDir)
	for _, lang := range groundtruth.Languages {
		l := layered[lang]
		t.Run(string(lang), func(t *testing.T) {
			modules := map[string]bool{}
			for _, m := range l.ModulePaths() {
				modules[m] = true
			}
			// Imports of package marker files (Python's app/lN/__init__.py)
			// are outside the generated module graph, so only edges between
			// modules are scored.
			var imports []groundtruth.Edge
			for _, e := range graph.imports {
				if modules[e.From] && modules[e.To] {
					imports = append(imports, e)
				}
			}
			differences := graph.unknownSymbols(l.CallEdges())
			differences = append(differences, groundtruth.DiffEdges("import", l.ImportEdges(), imports)...)
			fromModule := func(symbol string) bool {
				file, _, _ := strings.Cut(symbol, "#")
				return modules[file]
			}
			differences = append(differences, groundtruth.DiffEdges("call", l.CallEdges(), edgesFrom(graph.calls, fromModule))...)
			// Each impact call pays a fixed start-up cost, so the modules are
			// scored a few at a time.
			var (
				mu       sync.Mutex
				wg       sync.WaitGroup
				failures []error
			)
			slots := make(chan struct{}, 4)
			for _, module := range l.ModulePaths() {
				wg.Go(func() {
					slots <- struct{}{}
					defer func() { <-slots }()
					found, err := impactDifferences(t.Context(), repo, dataDir, l, module)
					mu.Lock()
					defer mu.Unlock()
					differences = append(differences, found...)
					if err != nil {
						failures = append(failures, err)
					}
				})
			}
			wg.Wait()
			if err := errors.Join(failures...); err != nil {
				t.Fatal(err)
			}
			t.Logf("%d modules, %d import edges, %d call edges scored", len(modules), len(l.ImportEdges()), len(l.CallEdges()))
			slices.Sort(differences)
			requireGroundTruth(t, groundtruth.LayeredID(lang), differences)
		})
	}
}

// impactDifferences compares impact --depth all for a module's run with the
// generator's dependents of that module.
func impactDifferences(ctx context.Context, repo, dataDir string, l groundtruth.Layered, module string) ([]string, error) {
	out, err := runGroundTruth(ctx, repo, dataDir, "impact", "--head", "--symbol", groundtruth.RunName, "--file", module, "--depth", "all", "--format", "json")
	if err != nil {
		return nil, err
	}
	var report struct {
		Focus *struct {
			FilePath      string `json:"file_path"`
			QualifiedName string `json:"qualified_name"`
		} `json:"focus"`
		Traversal *struct {
			Truncated bool `json:"truncated"`
			Results   []struct {
				Endpoint struct {
					FilePath      string `json:"file_path"`
					QualifiedName string `json:"qualified_name"`
				} `json:"endpoint"`
			} `json:"results"`
		} `json:"traversal"`
	}
	if err := json.Unmarshal(out, &report); err != nil {
		return nil, fmt.Errorf("impact %s: %w\n%s", module, err, out)
	}
	if report.Focus == nil || groundtruth.Symbol(report.Focus.FilePath, report.Focus.QualifiedName) != groundtruth.RunSymbol(module) {
		return []string{fmt.Sprintf("impact %s: focus is not %s", module, groundtruth.RunSymbol(module))}, nil
	}
	if report.Traversal == nil {
		return []string{fmt.Sprintf("impact %s: no traversal", module)}, nil
	}
	if report.Traversal.Truncated {
		return []string{fmt.Sprintf("impact %s: traversal truncated", module)}, nil
	}
	want := map[string]bool{}
	for _, d := range l.Dependents(module) {
		want[groundtruth.RunSymbol(d)] = true
	}
	got := map[string]bool{}
	for _, r := range report.Traversal.Results {
		got[groundtruth.Symbol(r.Endpoint.FilePath, r.Endpoint.QualifiedName)] = true
	}
	var differences []string
	for s := range want {
		if !got[s] {
			differences = append(differences, fmt.Sprintf("missing dependent %s <- %s", module, s))
		}
	}
	for s := range got {
		if !want[s] {
			differences = append(differences, fmt.Sprintf("extra dependent %s <- %s", module, s))
		}
	}
	if len(want) != len(got) {
		differences = append(differences, fmt.Sprintf("dependent count %s = %d, want %d", module, len(got), len(want)))
	}
	return differences, nil
}

// TestGroundTruthCallShapes scores the engine's CALLS edges on a fixed list of
// call shapes. Each shape lists the edges that must exist and the edges a
// by-name guess would add, which must not.
func TestGroundTruthCallShapes(t *testing.T) {
	repo, _ := groundTruthRepo(t)
	graph := loadGroundTruthGraph(t, repo, t.TempDir())
	got := map[groundtruth.Edge]bool{}
	for _, e := range graph.calls {
		got[e] = true
	}
	for _, s := range groundtruth.CallShapes() {
		t.Run(s.ID(), func(t *testing.T) {
			differences := graph.unknownSymbols(append(slices.Clone(s.Must), s.MustNot...))
			for _, e := range s.Must {
				if !got[e] {
					differences = append(differences, "missing call "+e.String())
				}
			}
			for _, e := range s.MustNot {
				if got[e] {
					differences = append(differences, "forbidden call "+e.String())
				}
			}
			requireGroundTruth(t, s.ID(), differences)
		})
	}
}
