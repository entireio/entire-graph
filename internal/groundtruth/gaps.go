package groundtruth

import (
	_ "embed"
	"fmt"
	"slices"
	"strings"
)

// gaps.txt lists the engine's known wrong answers against these fixtures.
//
//go:embed gaps.txt
var gapsFile string

// Gap is one recorded wrong answer: a difference the scoring tests report
// today, with the reason it is accepted for now.
type Gap struct {
	Fixture    string
	Difference string
	Reason     string
	Line       int
}

// Gaps parses gaps.txt. Each non-comment line is
//
//	<fixture> | <difference> | <reason>
//
// where fixture and difference are exactly what the scoring test reports.
func Gaps() ([]Gap, error) {
	var gaps []Gap
	for i, line := range strings.Split(gapsFile, "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		parts := strings.Split(line, " | ")
		if len(parts) != 3 || parts[0] == "" || parts[1] == "" || strings.TrimSpace(parts[2]) == "" {
			return nil, fmt.Errorf("gaps.txt:%d: want \"<fixture> | <difference> | <reason>\", got %q", i+1, line)
		}
		gaps = append(gaps, Gap{Fixture: parts[0], Difference: parts[1], Reason: parts[2], Line: i + 1})
	}
	return gaps, nil
}

// Score compares the differences a scoring test found for one fixture with
// the gaps recorded for it. It returns one problem per unrecorded difference
// and one per recorded gap that no longer reproduces, so a fixed gap fails
// until its entry is removed and the list cannot go stale.
func Score(fixture string, differences []string, gaps []Gap) []string {
	recorded := map[string]Gap{}
	for _, g := range gaps {
		if g.Fixture == fixture {
			recorded[g.Difference] = g
		}
	}
	var problems []string
	found := map[string]bool{}
	for _, d := range differences {
		found[d] = true
		if _, ok := recorded[d]; !ok {
			problems = append(problems, fmt.Sprintf("%s: wrong answer: %s", fixture, d))
		}
	}
	for d, g := range recorded {
		if !found[d] {
			problems = append(problems, fmt.Sprintf("%s: recorded gap at gaps.txt:%d no longer reproduces, remove it: %s", fixture, g.Line, d))
		}
	}
	slices.Sort(problems)
	return problems
}

// LayeredID names a layered fixture in recorded gaps.
func LayeredID(lang Language) string { return "layered/" + strings.ToLower(string(lang)) }

// FixtureIDs lists every fixture a gap may name.
func FixtureIDs() []string {
	var ids []string
	for _, lang := range Languages {
		ids = append(ids, LayeredID(lang))
	}
	for _, s := range CallShapes() {
		ids = append(ids, s.ID())
	}
	return ids
}

// DiffEdges reports the edges missing from got and the edges got has that
// want does not, as "missing <kind> <edge>" and "extra <kind> <edge>".
func DiffEdges(kind string, want, got []Edge) []string {
	wantSet := map[Edge]bool{}
	for _, e := range want {
		wantSet[e] = true
	}
	gotSet := map[Edge]bool{}
	for _, e := range got {
		gotSet[e] = true
	}
	var out []string
	for e := range wantSet {
		if !gotSet[e] {
			out = append(out, "missing "+kind+" "+e.String())
		}
	}
	for e := range gotSet {
		if !wantSet[e] {
			out = append(out, "extra "+kind+" "+e.String())
		}
	}
	slices.Sort(out)
	return out
}
