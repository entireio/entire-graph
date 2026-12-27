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
