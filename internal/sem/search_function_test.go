package sem

import (
	"strings"
	"testing"
)

func queryFunctionFixture(t *testing.T, repo, query string) []SearchResult {
	t.Helper()
	response, err := SearchRepository(t.Context(), repo, "test", query, SearchOptions{
		Worktree: true,
		Profile:  ProfileFull,
		TopK:     10,
	})
	if err != nil {
		t.Fatal(err)
	}
	return response.Results
}

func checkFunctionLookup(t *testing.T, repo string, names ...string) {
	t.Helper()
	for _, name := range names {
		results := queryFunctionFixture(t, repo, name)
		if len(results) == 0 || results[0].SymbolName != name {
			t.Errorf("exact lookup %q lost its first result: %+v", name, results)
		}
	}
}

func TestSearchFunctionDocument(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "units.go", "package sampler\n\n// Marigold describes a glaze.\n"+
		strings.Repeat("// Reserve this detail for later.\n", 18)+`// Ceramic needs a steady hand.
func Tint() string {
    return "velvet"
}

// Ceramic glaze.
func Rinse() string { return "water" }
`)
	checkFunctionLookup(t, repo, "Tint", "Rinse")
	for _, query := range []string{"glaze ceramic velvet", "marigold ceramic velvet"} {
		results := queryFunctionFixture(t, repo, query)
		if len(results) == 0 {
			t.Fatalf("no results for %q", query)
		}
		first := results[0]
		if first.SymbolName != "Tint" || !containsString(first.Signals, "all-query-terms") {
			t.Errorf("%q first = %q %v, want Tint with all three terms", query, first.SymbolName, first.Signals)
		}
	}
}

func TestSearchFunctionDocumentBounds(t *testing.T) {
	// A small display window must neither split the document nor absorb a
	// detached comment, even when both ends of the function matched.
	lines := strings.Split("// detached\n\n// saffron\n// powder\nfunc Grind() {\n"+
		strings.Repeat("    work()\n", 20)+"    mill()\n}", "\n")
	symbol := SymbolRecord{ID: "unit", Name: "Grind", Kind: "function", StartLine: 5, EndLine: len(lines)}
	candidates, _ := candidatesForFile(buildSearchQuery("saffron grind mill detached"), "units.go", "Go",
		lines, []SymbolRecord{symbol}, SearchOptions{ContextLines: 1, MaxRegionLines: 6, MaxSnippetLines: 3})
	hits := 0
	for _, c := range candidates {
		r := c.result
		if r.SymbolID != symbol.ID {
			continue
		}
		hits++
		if c.termCounts["saffron"] != 1 || c.termCounts["grind"] != 1 || c.termCounts["mill"] != 1 || c.termCounts["detached"] != 0 {
			t.Errorf("function counts = %v", c.termCounts)
		}
		if r.EndLine-r.StartLine+1 > 6 || r.SnippetEndLine-r.SnippetStartLine+1 > 3 ||
			r.SnippetStartLine < r.StartLine || r.SnippetEndLine > r.EndLine || r.FocusLine < r.SnippetStartLine || r.FocusLine > r.SnippetEndLine {
			t.Errorf("display escaped its bounds: %+v", r)
		}
	}
	if hits != 1 {
		t.Fatalf("got %d candidates for one function", hits)
	}
}

func TestSearchPartialNameCoverage(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "units.go", `package sampler
func Harbor() {}
// Retrieve the harbor tide chart.
func Compass() {}
`)
	checkFunctionLookup(t, repo, "Harbor", "Compass")
	results := queryFunctionFixture(t, repo, "harbor tide chart")
	if len(results) == 0 || results[0].SymbolName != "Compass" {
		t.Errorf("wanted Compass first for a complete description, got %d results", len(results))
	}
}

func TestSearchNameBonusCountsDistinctPresentWords(t *testing.T) {
	symbol := SymbolRecord{ID: "unit", Name: "HarborWatch", Kind: "function", StartLine: 1, EndLine: 1}
	score := func(query string) float64 {
		t.Helper()
		df := map[string]int{"harbor": 1, "tide": 1, "chart": 1}
		q := buildSearchQuery(query).withCorpusPresence(df)
		c, ok := makeSearchCandidate(q, "units.go", "Go", []string{"func HarborWatch() {}"}, 1, 1, symbol, 1)
		if !ok {
			t.Fatalf("missing candidate for %q", query)
		}
		// Isolate the name contribution from BM25 and body coverage.
		c.termCounts = nil
		candidates := []searchCandidate{c}
		scoreSearchCandidates(candidates, q, df, 1)
		return candidates[0].score
	}
	one, half, third := score("harbor"), score("harbor tide"), score("harbor tide chart")
	if !(one > half && half > third) {
		t.Errorf("one name word at 1/1, 1/2, 1/3 coverage scored %v, %v, %v", one, half, third)
	}
	for _, query := range []string{"harbor tide tide", "harbor tide xyzzy", "the harbor tide"} {
		if got := score(query); got != half {
			t.Errorf("%q score = %v, want %v", query, got, half)
		}
	}
}
