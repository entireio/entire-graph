package groundtruth

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"maps"
	"reflect"
	"slices"
	"strings"
	"testing"
)

func digest(l Layered) string {
	h := sha256.New()
	for _, p := range slices.Sorted(maps.Keys(l.Files)) {
		fmt.Fprintf(h, "%s\x00%s\x00", p, l.Files[p])
	}
	for _, imp := range l.Imports {
		fmt.Fprintf(h, "%s\x00%s\x00%s\x00%s\x00", imp.From, imp.To, imp.Style, imp.Spec)
	}
	return hex.EncodeToString(h.Sum(nil))
}

func TestLayeredIsReproducibleFromSeed(t *testing.T) {
	for _, lang := range Languages {
		a, b := GenerateLayered(Seed, lang), GenerateLayered(Seed, lang)
		if !reflect.DeepEqual(a, b) {
			t.Fatalf("%s: two generations from seed %d differ", lang, Seed)
		}
		if other := GenerateLayered(Seed+1, lang); reflect.DeepEqual(a.Imports, other.Imports) {
			t.Fatalf("%s: seeds %d and %d produced the same imports", lang, Seed, Seed+1)
		}
	}
}

// TestLayeredScoredFixtureIsPinned pins the fixture the scoring tests use, so
// a generator or random-source change cannot silently move the recorded
// layered gaps onto a different graph. A deliberate generator change updates
// these digests and re-derives the layered entries in gaps.txt.
func TestLayeredScoredFixtureIsPinned(t *testing.T) {
	want := map[Language]string{
		TypeScript: "48714282b8a1af50a80ec8f2d4fd6cd7a8c81bfe15cfaba682655b4655a8790c",
		Python:     "43f2beb22e98661d704edd323c7bb505aab76ffc983d2c220c801188fa30d078",
	}
	for _, lang := range Languages {
		if got := digest(GenerateLayered(Seed, lang)); got != want[lang] {
			t.Errorf("%s fixture digest for seed %d = %s, want %s", lang, Seed, got, want[lang])
		}
	}
}

func TestLayeredShape(t *testing.T) {
	for _, lang := range Languages {
		for seed := uint64(1); seed <= 64; seed++ {
			l := GenerateLayered(seed, lang)
			layer := map[string]int{}
			for _, m := range l.Modules {
				layer[m.Path] = m.Layer
				if _, ok := l.Files[m.Path]; !ok {
					t.Fatalf("%s seed %d: module %s has no file", lang, seed, m.Path)
				}
			}
			if len(l.Modules) != layerCount*layerWidth {
				t.Fatalf("%s seed %d: %d modules", lang, seed, len(l.Modules))
			}
			imported := map[string]bool{}
			styles := map[string]bool{}
			for _, imp := range l.Imports {
				if layer[imp.To] <= layer[imp.From] {
					t.Fatalf("%s seed %d: %s imports %s, which is not in a deeper layer", lang, seed, imp.From, imp.To)
				}
				if line := importLine(lang, imp); !strings.Contains(l.Files[imp.From], line) {
					t.Fatalf("%s seed %d: %s does not contain %q:\n%s", lang, seed, imp.From, line, l.Files[imp.From])
				}
				imported[imp.To] = true
				styles[imp.Style] = true
			}
			for _, m := range l.Modules {
				if m.Layer > 0 && !imported[m.Path] {
					t.Fatalf("%s seed %d: %s has no importer", lang, seed, m.Path)
				}
			}
			for _, style := range Styles(lang) {
				if !styles[style] {
					t.Errorf("%s seed %d: import style %s unused", lang, seed, style)
				}
			}
		}
	}
}

// importLine is the start of the statement a style must write for imp.
func importLine(lang Language, imp Import) string {
	switch imp.Style {
	case StylePyAbsoluteFrom, StylePyRelativeFrom:
		return "from " + imp.Spec + " import run as "
	case StylePyImportAs:
		return "import " + imp.Spec + " as "
	case StylePyFromPackageMod:
		pkg, name, _ := strings.Cut(strings.TrimPrefix(imp.Spec, "app."), ".")
		return "from app." + pkg + " import " + name + " as "
	}
	return fmt.Sprintf(" from %q;", imp.Spec)
}

// TestLayeredDependentsMatchClosure checks Dependents, which walks importers
// breadth-first, against a transitive closure computed by repeated squaring of
// the import relation.
func TestLayeredDependentsMatchClosure(t *testing.T) {
	for _, lang := range Languages {
		l := GenerateLayered(Seed, lang)
		reach := map[Edge]bool{}
		for _, e := range l.ImportEdges() {
			reach[e] = true
		}
		paths := l.ModulePaths()
		for changed := true; changed; {
			changed = false
			for _, a := range paths {
				for _, b := range paths {
					for _, c := range paths {
						if reach[Edge{a, b}] && reach[Edge{b, c}] && !reach[Edge{a, c}] {
							reach[Edge{a, c}] = true
							changed = true
						}
					}
				}
			}
		}
		total := 0
		for _, m := range paths {
			var want []string
			for _, d := range paths {
				if reach[Edge{d, m}] {
					want = append(want, d)
				}
			}
			got := l.Dependents(m)
			if !slices.Equal(got, want) {
				t.Errorf("%s: dependents of %s = %v, want %v", lang, m, got, want)
			}
			total += len(got)
		}
		if total == 0 {
			t.Fatalf("%s: no module has dependents", lang)
		}
	}
}

func TestLayeredCallEdges(t *testing.T) {
	for _, lang := range Languages {
		l := GenerateLayered(Seed, lang)
		calls := l.CallEdges()
		if want := len(l.Modules) + len(l.ImportEdges()); len(calls) != want {
			t.Fatalf("%s: %d call edges, want %d (one helper call per module plus one per import)", lang, len(calls), want)
		}
		for _, imp := range l.ImportEdges() {
			if !slices.Contains(calls, Edge{RunSymbol(imp.From), RunSymbol(imp.To)}) {
				t.Fatalf("%s: import %s has no matching run call", lang, imp)
			}
		}
	}
}

func TestCallShapes(t *testing.T) {
	seen := map[string]bool{}
	for _, s := range CallShapes() {
		if seen[s.ID()] {
			t.Fatalf("duplicate shape %s", s.ID())
		}
		seen[s.ID()] = true
		if len(s.MustNot) == 0 {
			t.Errorf("%s: no must-not edge", s.ID())
		}
		for _, e := range append(slices.Clone(s.Must), s.MustNot...) {
			for _, end := range []string{e.From, e.To} {
				file, name, ok := strings.Cut(end, "#")
				if !ok || name == "" {
					t.Fatalf("%s: endpoint %q is not file#name", s.ID(), end)
				}
				if _, ok := s.Files[file]; !ok {
					t.Fatalf("%s: endpoint %q names a file the shape does not write", s.ID(), end)
				}
			}
		}
		for _, must := range s.Must {
			if slices.Contains(s.MustNot, must) {
				t.Fatalf("%s: %s is both required and forbidden", s.ID(), must)
			}
		}
	}
}

func TestGapsNameKnownFixtures(t *testing.T) {
	gaps, err := Gaps()
	if err != nil {
		t.Fatal(err)
	}
	known := map[string]bool{}
	for _, id := range FixtureIDs() {
		known[id] = true
	}
	seen := map[string]bool{}
	for _, g := range gaps {
		if !known[g.Fixture] {
			t.Errorf("gaps.txt:%d names unknown fixture %q", g.Line, g.Fixture)
		}
		key := g.Fixture + " | " + g.Difference
		if seen[key] {
			t.Errorf("gaps.txt:%d repeats %q", g.Line, key)
		}
		seen[key] = true
	}
}

func TestScoreReportsUnrecordedAndStaleGaps(t *testing.T) {
	gaps := []Gap{
		{Fixture: "layered/python", Difference: "missing import a -> b", Reason: "known", Line: 7},
		{Fixture: "layered/python", Difference: "extra call c -> d", Reason: "known", Line: 8},
		{Fixture: "layered/typescript", Difference: "missing import a -> b", Reason: "other fixture", Line: 9},
	}
	if problems := Score("layered/python", []string{"missing import a -> b", "extra call c -> d"}, gaps); len(problems) != 0 {
		t.Fatalf("recorded differences: problems = %v, want none", problems)
	}
	problems := Score("layered/python", []string{"missing import a -> b", "missing call e -> f"}, gaps)
	want := []string{
		"layered/python: recorded gap at gaps.txt:8 no longer reproduces, remove it: extra call c -> d",
		"layered/python: wrong answer: missing call e -> f",
	}
	if !slices.Equal(problems, want) {
		t.Fatalf("problems = %q, want %q", problems, want)
	}
	if problems := Score("layered/typescript", nil, gaps); len(problems) != 1 || !strings.Contains(problems[0], "gaps.txt:9") {
		t.Fatalf("a fixed gap must fail until removed: problems = %q", problems)
	}
}

func TestDiffEdges(t *testing.T) {
	want := []Edge{{"a", "b"}, {"a", "c"}}
	got := []Edge{{"a", "b"}, {"a", "d"}, {"a", "b"}}
	diff := DiffEdges("import", want, got)
	if !slices.Equal(diff, []string{"extra import a -> d", "missing import a -> c"}) {
		t.Fatalf("diff = %q", diff)
	}
	if diff := DiffEdges("import", want, want); len(diff) != 0 {
		t.Fatalf("identical edges: diff = %q", diff)
	}
}

func findShape(t *testing.T, id string) CallShape {
	t.Helper()
	for _, s := range CallShapes() {
		if s.ID() == id {
			return s
		}
	}
	t.Fatalf("no shape %s", id)
	return CallShape{}
}

// TestCallShapeDifferencesRejectEveryOtherTarget covers a by-name guess that
// picks a same-named definition other than the shape's own decoy: it must
// fail as surely as an edge to the decoy does.
func TestCallShapeDifferencesRejectEveryOtherTarget(t *testing.T) {
	bare := findShape(t, "calls/python/unresolved-bare")
	caller := bare.MustNot[0].From
	elsewhere := Edge{From: caller, To: RunSymbol("app/l3/m1.py")}
	unrelated := Edge{From: "app/l0/m1.py#run", To: RunSymbol("app/l3/m1.py")}
	if diff := bare.Differences([]Edge{unrelated}); len(diff) != 0 {
		t.Fatalf("edges from callers the shape does not score: diff = %q", diff)
	}
	if diff := bare.Differences([]Edge{elsewhere, unrelated}); !slices.Equal(diff, []string{"forbidden call " + elsewhere.String()}) {
		t.Fatalf("by-name guess to another module: diff = %q", diff)
	}
	if diff := bare.Differences(bare.MustNot); !slices.Equal(diff, []string{"forbidden call " + bare.MustNot[0].String()}) {
		t.Fatalf("by-name guess to the decoy: diff = %q", diff)
	}

	named := findShape(t, "calls/typescript/named-import")
	if diff := named.Differences(append(slices.Clone(named.Must), named.Must...)); len(diff) != 0 {
		t.Fatalf("exactly the required edges: diff = %q", diff)
	}
	if diff := named.Differences(nil); !slices.Equal(diff, []string{"missing call " + named.Must[0].String()}) {
		t.Fatalf("no edges: diff = %q", diff)
	}
}
