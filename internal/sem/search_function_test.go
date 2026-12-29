package sem

import (
	"context"
	"maps"
	"math"
	"path/filepath"
	"slices"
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
		if len(results) == 0 || results[0].SymbolName != name || results[0].SymbolID == "" {
			t.Errorf("exact lookup %q lost its first result: %+v", name, results)
		}
	}
}

// Exercise both graph readers on the same parsed declarations. A second
// committed query can read the store built by the first.
func checkScoringModes(t *testing.T, files map[string]string, query string, check func(*testing.T, []SearchResult)) {
	t.Helper()
	repo, cache := filepath.Join(t.TempDir(), "sample"), t.TempDir()
	for path, source := range files {
		write(t, repo, path, source)
	}
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Fixture")
	git(t, repo, "config", "user.email", "fixture@local.invalid")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "search examples")
	t.Setenv(searchStoreEnv, "1")
	for _, mode := range []string{"worktree", "committed", "reopened"} {
		t.Run(mode, func(t *testing.T) {
			response, err := SearchRepository(t.Context(), repo, "test", query, SearchOptions{
				Worktree: mode == "worktree", Profile: ProfileFull, IndexAllFiles: true, TopK: 10, CacheDir: cache,
			})
			if err != nil {
				t.Fatal(err)
			}
			if len(response.Results) == 0 {
				t.Fatalf("no matches for %q", query)
			}
			check(t, response.Results)
		})
	}
}

func TestSearchExactSymbolKeepsDeclaration(t *testing.T) {
	// Same name, different IDs. The longer comment must not reverse the
	// choice between declarations. Swap paths to rule out a path tie-break.
	for _, tc := range []struct{ name, a, b string }{
		{"original", "alpha", "bravo"}, {"reversed", "bravo", "alpha"},
		{"covering test", "alpha", "bravo"}, {"plural in body", "alpha", "bravo"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			a, b := tc.a, tc.b
			files := map[string]string{
				a + "/item.go": "package " + a + "\n\n" + strings.Repeat("// glaze shade\n", 32) + "func Polish() int { return 1 }\n",
				b + "/item.go": "package " + b + "\n\nfunc Polish() int {\n    var counter int\n" + strings.Repeat("    counter++\n", 13) + "    return counter\n}\n",
			}
			switch tc.name {
			case "covering test":
				files[b+"/item_test.go"] = "package " + b + "\nimport \"testing\"\nfunc TestPolishClay(t *testing.T) { if Polish() < 1 { t.Fail() } }\n"
			case "plural in body":
				files[b+"/item.go"] = strings.ReplaceAll(files[b+"/item.go"], "counter", "polishes")
			}
			checkScoringModes(t, files, "Polish", func(t *testing.T, results []SearchResult) {
				want := "local/sample:Go:" + a + "/item.go:function:Polish"
				if first := results[0]; first.SymbolID != want || first.SymbolStartLine != 35 || !containsString(first.Signals, "exact-symbol") {
					t.Errorf("first = %s line %d %v, want %s line 35", first.SymbolID, first.SymbolStartLine, first.Signals, want)
				}
			})
		})
	}
}

func TestSearchExactSymbolOtherDocument(t *testing.T) {
	// A third document changes the average length used by BM25. The
	// preferred declaration on main changes when the long body is present.
	files := map[string]string{
		"alpha/item.go": "package alpha\n\nfunc Polish() string { return \"sparrow\" }\n",
		"bravo/item.go": "package bravo\n\nfunc Polish() string {\n    var counter int\n" + strings.Repeat("    counter++\n", 13) + "    return \"polish\"\n}\n",
	}
	for _, tc := range []struct{ name, text, want string }{
		{"pair", "", "alpha"}, {"literal", "polish", "bravo"}, {"plural", "polishes", "alpha"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if tc.text != "" {
				files["charlie/item.go"] = "package charlie\n\nfunc Finish() string {\n    var counter int\n" +
					strings.Repeat("    counter = counter + len(\"copper\")\n", 46) + "    return \"" + tc.text + "\"\n}\n"
			}
			checkScoringModes(t, files, "Polish", func(t *testing.T, hits []SearchResult) {
				first := hits[0]
				want := "local/sample:Go:" + tc.want + "/item.go:function:Polish"
				if first.SymbolID != want || first.SymbolStartLine != 3 || !containsString(first.Signals, "exact-symbol") {
					t.Errorf("first = %s at %d %v, want %s at 3", first.SymbolID, first.SymbolStartLine, first.Signals, want)
				}
			})
		})
	}
}

func TestSearchAttachedDocumentation(t *testing.T) {
	for _, tc := range []struct{ path, source, name string }{
		{"units.rs", "/// marigold\n/// apricot\n#[inline]\npub fn polish() -> &'static str { \"saffron\" }\n", "polish"},
		{"units.rs", "/// marigold\n/// apricot\n#[inline] // cold path\npub fn polish() -> &'static str { \"saffron\" }\n", "polish"},
		{"units.rs", "/// marigold\n/// apricot\n#[cfg_attr(\n    feature = \"frost\",\n    inline\n)]\npub fn polish() -> &'static str { \"saffron\" }\n", "polish"},
		{"units.go", "package sampler\n/* marigold\nline with /* slash star\napricot\n*/\nfunc Polish() string {return \"saffron\"}\n", "Polish"},
		{"units.go", "package sampler\n/* marigold\nAn example begins here\n/* literal\napricot\n*/\nfunc Polish() string {return \"saffron\"}\n", "Polish"},
	} {
		t.Run(tc.path, func(t *testing.T) {
			repo := t.TempDir()
			write(t, repo, tc.path, tc.source)
			hits := queryFunctionFixture(t, repo, "marigold saffron")
			if len(hits) == 0 {
				t.Fatalf("missing %s", tc.name)
			}
			if first := hits[0]; first.SymbolName != tc.name || !containsString(first.Signals, "all-query-terms") {
				t.Errorf("missing documentation or body on %s: got %s %v", tc.name, first.SymbolID, first.Signals)
			}
		})
	}
}

func TestSearchRustDocumentationLiterals(t *testing.T) {
	for _, tc := range []struct{ name, attribute string }{
		{"unicode", `#[doc = "Use \u{03B1}"]`},
		{"quoted bracket", `#[doc = r#"Use "]" here"#]`},
		{"multiline", "#[doc = \"Use\nalpha\"]"},
		{"raw multiline", "#[doc = r#\"Use\nalpha\"#]"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			write(t, repo, "units.rs", "/// marigold\n/// apricot\n"+tc.attribute+
				"\npub fn polish() -> &'static str { \"saffron\" }\n")
			hits := queryFunctionFixture(t, repo, "marigold saffron")
			if len(hits) != 1 || hits[0].SymbolName != "polish" || hits[0].StartLine != 1 ||
				!containsString(hits[0].Signals, "all-query-terms") {
				t.Fatalf("wanted one result combining docs and body, got %+v", hits)
			}
		})
	}
}

func TestSearchRustAttributeDocumentAcrossStores(t *testing.T) {
	// The apparent attribute and item terminators are text inside the raw string.
	source := `pub fn earlier() {}
/// marigold
#[doc = r##"Use "]" here;
#[inline]
}
"# still inside"##] #[inline] // trailing ]
pub fn polish() -> &'static str { "saffron" }
`
	checkScoringModes(t, map[string]string{"units.rs": source}, "marigold saffron", func(t *testing.T, hits []SearchResult) {
		if len(hits) != 1 || hits[0].SymbolID != "local/sample:Rust:units.rs:function:polish" ||
			hits[0].StartLine != 2 || hits[0].SymbolStartLine != 7 || !containsString(hits[0].Signals, "all-query-terms") {
			t.Fatalf("wanted only polish with its full documentation, got %+v", hits)
		}
	})
}

func TestSearchDocumentationBoundaries(t *testing.T) {
	for _, tc := range []struct {
		language, prefix string
		want             int
	}{
		{"Rust", "/// first\n#[doc = \"a ] // b\"]\n#[inline] // ]\n", 1},
		{"Rust", "/// first\n#[inline] #[cold]\n", 1},
		{"Rust", "/// first\n#[inline] #[cold] // both\n", 1},
		{"Rust", "/// first\n#[doc = \"Use \\u{1F600} \\\" ] \\\"\"] // more ]\n", 1},
		{"Rust", "/// first\n#[doc = \"Use\\\n   alpha\"]\n", 1},
		{"Rust", "/// first\n#[doc = r\"Use /* ] */\"]\n", 1},
		{"Rust", "/// first\n#[doc = r#\"Use\n// ]\"#]\n", 1},
		{"Rust", "/// first\n#[doc = \"Use\n\n}\nalpha\"] /* outer /* ] */ */\n", 1},
		{"Rust", "/// first\n#[doc = r#\"Use\"#] /* more\ntext */\n", 1},
		{"Rust", "#[allow(dead_code)]\nimpl Kiln {\n    /// first\n    #[doc = r#\"Use \" ]\"#]\n", 3},
		{"Rust", "#[allow(dead_code)]\nmod kiln {\n    /// first\n    #[doc = \"\\u{03B1}\"]\n", 3},
		{"Rust", "/// detached\n#[doc = r#\"Use ]\"]\n", 3},
		{"Rust", "/// detached\n#[doc = \"Use\nalpha]\n", 4},
		{"Rust", "/// detached\n#[doc = r#\"]\"#]\n\n", 4},
		{"Rust", "/// detached\n#[doc = r#\"]\"#] fn earlier() {} #[cold]\n", 3},
		{"Rust", "/// first\n#[cfg_attr(\n    feature = \"[\", // ]\n    inline\n)] /* note */\n", 1},
		{"Rust", "/// detached\n\n#[inline]\n", 3},
		{"Rust", "/// detached\n#[inline]\nfn earlier() {} // ]\n", 4},
		{"Rust", "/// detached\n#[inline] fn earlier() {}\n", 3},
		{"Rust", "/// detached\n#[inline] fn earlier() {} #[cold]\n", 3},
		{"Rust", "/// detached\n#![allow(unused)]\n", 3},
		{"Rust", "/// detached\n#[foo([1, 2])\n", 3},
		{"Rust", "//! module docs\n/// function docs\n", 2},
		{"Rust", "/*! module docs */\n", 2},
		{"Rust", "/** outer\n/* inner */\n*/\n", 1},
		{"Go", "/* earlier */\nvar n int\n/* attached\n/* example\n*/\n", 3},
		{"Go", "/* earlier */\nvar n int /* trailing */\n", 3},
		{"Go", "/* earlier */ var n int /* trailing */\n", 2},
		{"Go", "var banner = `\n/* raw\n`\n/* docs */\n", 4},
		{"Go", "var banner = `\n*/\n`\n/* docs */\n", 4},
		{"Go", "var banner = `\n*/\n/* fake\n`\n/* docs\n/* literal\n*/\n", 5},
		{"Go", "var banner = `\n*/\n` /* trailing */\n", 4},
		{"Go", "/* earlier */ var n int // */\n", 2},
		{"Go", "/* docs */\nfunc earlier() {}\n/* more docs */\n", 3},
		{"Go", "var n int /* trailing\n/* literal\n*/\n", 4},
		{"Go", "/* detached */\n\n", 3},
	} {
		lines := strings.Split(tc.prefix+"declaration", "\n")
		docs := searchFunctionDocs{lines: lines, language: tc.language}
		if got := docs.functionStart(t.Context(), len(lines), 0); got != tc.want {
			t.Errorf("%s prefix %q: got start %d, want %d", tc.language, tc.prefix, got, tc.want)
		}
	}
}

func TestSearchDocumentationStopsAtSibling(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "units.ts", "export class Ceramic {\n  #unrelated() { return 'marigold'; }\n"+
		strings.Repeat("  // attached details\n", 12)+"  polish() { return 'saffron'; }\n}\n")
	for _, term := range []string{"attached", "marigold"} {
		found := false
		for _, r := range queryFunctionFixture(t, repo, term+" saffron") {
			if r.SymbolName == "polish" && containsString(r.Signals, "body") {
				found = true
				if containsString(r.Signals, "all-query-terms") != (term == "attached") {
					t.Errorf("wrong documentation for %q on %s: %v", term, r.SymbolID, r.Signals)
				}
			}
		}
		if !found {
			t.Errorf("missing method body for %q", term)
		}
	}
}

func TestSearchDocumentationStopsAtOuterSibling(t *testing.T) {
	// The parser's outer range includes a trailing comment after a
	// nested declaration. Only the next comment belongs to Press.
	const text = "def prior():\n    def inner(): pass\n    # unrelated\n# imprint\ndef press(): pass"
	const path = "work.py"
	symbols := []SymbolRecord{
		{ID: "outer", FilePath: path, Kind: "function", Name: "prior", StartLine: 1, EndLine: 3},
		{ID: "inner", FilePath: path, Kind: "function", Name: "inner", StartLine: 2, EndLine: 2},
		{ID: "target", FilePath: path, Kind: "function", Name: "press", StartLine: 5, EndLine: 5},
	}
	q := buildSearchQuery("imprint copper unrelated")
	opts := SearchOptions{ContextLines: 3, MaxRegionLines: 12, MaxSnippetLines: 12}
	direct, _ := candidatesForFile(t.Context(), q, path, "Python", strings.Split(text, "\n"), symbols, opts)
	test := SymbolRecord{ID: "test", FilePath: "test_work.py", Kind: "function", Name: "test_copper"}
	index, err := indexSearchSymbols(t.Context(), append(slices.Clone(symbols), test), nil)
	if err != nil {
		t.Fatal(err)
	}
	hit := searchCandidate{result: SearchResult{
		SymbolID: test.ID, FilePath: test.FilePath, Kind: test.Kind, SymbolName: test.Name, Signals: []string{"symbol-name"},
	}}
	edges := []RelationRecord{{FromID: test.ID, ToID: "target", Type: "CALLS", TargetKind: "symbol", Resolution: "exact"}}
	viaTest := addSearchTestNames(t.Context(), []searchCandidate{hit}, q, edges, index, map[string][]SymbolRecord{path: symbols},
		func(file string) (string, bool) { return text, file == path }, map[string]string{path: "Python"}, opts)
	for mode, candidates := range map[string][]searchCandidate{"direct": direct, "test": viaTest} {
		i := slices.IndexFunc(candidates, func(c searchCandidate) bool { return c.result.SymbolID == "target" })
		if i < 0 {
			t.Fatalf("%s lost the target", mode)
		}
		c := candidates[i]
		if c.result.StartLine != 4 || c.termCounts["imprint"] != 1 || c.termCounts["unrelated"] != 0 ||
			(c.termCounts["copper"] == 1) != (mode == "test") {
			t.Errorf("%s start %d, counts %v", mode, c.result.StartLine, c.termCounts)
		}
	}
}

func TestSearchDocumentationHonorsCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	var docs searchFunctionDocs
	docs.language = "Rust"
	for range 64 {
		docs.lines = append(docs.lines, "/// documentation", "#[inline]", "fn run() {}")
		line := len(docs.lines)
		docs.symbols = append(docs.symbols, SymbolRecord{StartLine: line, EndLine: line})
	}
	for _, fn := range docs.symbols {
		if got := docs.functionStart(t.Context(), fn.StartLine, 0); got != fn.StartLine-2 {
			t.Errorf("live start %d, declaration %d", got, fn.StartLine)
		}
		if got := docs.functionStart(ctx, fn.StartLine, 0); got != fn.StartLine {
			t.Errorf("canceled lookup consumed attributes at %d", got)
		}
	}
	if len(searchRustAttributeStarts(ctx, docs.lines, 1, len(docs.lines))) != 0 {
		t.Error("parsed attributes after cancellation")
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
	candidates, _ := candidatesForFile(t.Context(), buildSearchQuery("saffron grind mill detached"), "units.go", "Go",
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

func TestSearchFunctionEvidenceLength(t *testing.T) {
	df := map[string]int{"orchard": 1, "frost": 1, "ribbon": 1}
	q := buildSearchQuery("orchard frost ribbon").withCorpusPresence(df)
	makeFunction := func(name, body string) searchCandidate {
		t.Helper()
		lines := strings.Split("func "+name+"() {\n"+body+"}", "\n")
		symbol := SymbolRecord{ID: name, Name: name, Kind: "function", StartLine: 1, EndLine: len(lines)}
		c, ok := makeSearchDocument(q, "units.go", "Go", lines, 1, len(lines), symbol,
			SearchOptions{MaxRegionLines: 12, MaxSnippetLines: 4}, nil)
		if !ok {
			t.Fatalf("missing candidate for %s", name)
		}
		return c
	}
	// The same three words occur once each. Extra work far from a tight
	// passage should not make it rank below three widely separated hits.
	padding := strings.Repeat("step()\n", 50)
	gap := strings.Repeat("step()\n", 15)
	passage := "orchard()\nfrost()\nribbon()\n"
	candidates := []searchCandidate{
		makeFunction("Prepare", padding+passage+padding),
		makeFunction("Expand", padding+padding+passage+padding),
		makeFunction("Scatter", "orchard()\n"+gap+"frost()\n"+gap+"ribbon()\n"),
	}
	scoreSearchCandidates(candidates, q, df, 1)
	for _, c := range candidates {
		if !containsString(c.result.Signals, "all-query-terms") {
			t.Errorf("%s lost evidence: %v", c.result.SymbolID, c.termCounts)
		}
	}
	tight, padded, scattered := candidates[0].score, candidates[1].score, candidates[2].score
	if tight != padded || tight <= scattered {
		t.Errorf("tight passage = %v, padded = %v, want equal and above scattered = %v", tight, padded, scattered)
	}
}

func TestSearchFunctionEvidenceWindow(t *testing.T) {
	// Repetition and substrings are weaker than distinct words on
	// adjacent lines. Keep all occurrences for whole-document scoring.
	lines := strings.Split("func Prepare() {\norchard()\norchard()\norchard()\n"+
		"orchardist(frosting, ribboned)\n"+strings.Repeat("step()\n", 40)+
		"orchard()\nfrost()\nstep()\nribbon()\n}", "\n")
	q := buildSearchQuery("orchard frost ribbon")
	symbol := SymbolRecord{ID: "unit", Name: "Prepare", Kind: "function", StartLine: 1, EndLine: len(lines)}
	c, ok := makeSearchDocument(q, "units.go", "Go", lines, 1, len(lines), symbol,
		SearchOptions{MaxRegionLines: 8, MaxSnippetLines: 4}, nil)
	if !ok || c.termCounts["orchard"] != 4 || c.termCounts["frost"] != 1 || c.termCounts["ribbon"] != 1 {
		t.Fatalf("function counts = %v", c.termCounts)
	}
	if got := c.result.Snippet; got != "orchard()\nfrost()\nstep()\nribbon()" {
		t.Errorf("expected the passage covering all three terms, got %q", got)
	}
	for _, limits := range []SearchOptions{
		{MaxRegionLines: 1, MaxSnippetLines: 6},
		{MaxRegionLines: 8, MaxSnippetLines: 1},
		{MaxRegionLines: 80, MaxSnippetLines: 80},
	} {
		other, ok := makeSearchDocument(q, "units.go", "Go", lines, 1, len(lines), symbol, limits, nil)
		if !ok || !maps.Equal(other.termCounts, c.termCounts) || other.docLength != c.docLength {
			t.Errorf("display limits changed scoring evidence to %v, length %d", other.termCounts, other.docLength)
		}
		r := other.result
		if r.FocusLine < r.SnippetStartLine || r.FocusLine > r.SnippetEndLine ||
			r.SnippetEndLine-r.SnippetStartLine+1 > min(limits.MaxSnippetLines, limits.MaxRegionLines) {
			t.Errorf("invalid focus %d in snippet %d-%d", r.FocusLine, r.SnippetStartLine, r.SnippetEndLine)
		}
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

func TestSearchWholeNameInDescription(t *testing.T) {
	// Both methods contain every query word. The preview's extra signature
	// match is just a local variable moved into the parameter list.
	checkScoringModes(t, map[string]string{"Basin.java": `class Basin {
    int drain(int count) {
        // Remove a packet from the queue.
        int stale = count;
        return stale;
    }

    int drainPreview(int stale) {
        // Remove a packet from the queue.
        int count = stale;
        return count;
    }
}
`}, "drain stale packet queue", func(t *testing.T, hits []SearchResult) {
		if hits[0].SymbolName != "drain" {
			t.Errorf("whole method name lost to %q at %g", hits[0].SymbolName, hits[0].Score)
		}
		if !slices.ContainsFunc(hits, func(hit SearchResult) bool {
			return hit.SymbolName == "drainPreview" && searchResultHasSignal(hit, "signature")
		}) {
			t.Error("missing compound name with a matching parameter")
		}
	})
}

func TestSearchWholeNameWithParameterVariants(t *testing.T) {
	// Only the variable spelling changes. A suffix must not let a single
	// matching parameter outrank the whole name and the same body evidence.
	const source = `class Wheel {
    // Rapid motion across a spindle.
    int roll(int speed) {
        int height = speed;
        return height;
    }
    // Rapid motion across a spindle.
    int rollDraft(int height) {
        int speed = height;
        return speed;
    }
}`
	for _, word := range []string{"height", "radius", "meters"} {
		t.Run(word, func(t *testing.T) {
			files := map[string]string{"Wheel.java": strings.ReplaceAll(source, "height", word)}
			checkScoringModes(t, files, "roll "+word+" motion spindle", func(t *testing.T, hits []SearchResult) {
				if len(hits) < 2 || hits[0].SymbolName != "roll" || hits[1].SymbolName != "rollDraft" {
					t.Fatalf("expected roll then rollDraft, got %v", hits)
				}
				if !searchResultHasSignal(hits[1], "signature") {
					t.Error("lost the parameter match")
				}
				for _, hit := range hits[:2] {
					if !searchResultHasSignal(hit, "all-query-terms") {
						t.Errorf("incomplete evidence for %s", hit.SymbolName)
					}
				}
			})
		})
	}
}

func TestSearchSharedAbbreviationRanking(t *testing.T) {
	// Both functions contain the same words. Only South has the second
	// spelling in its signature. It helps only if another word needs it.
	const source = `package sample
func North(first, slot int) int {
    // Journal.
    second := slot
    return second
}
func South(first, second int) int {
    // Journal.
    slot := second
    return slot
}`
	for _, tc := range []struct{ first, second, word, other string }{
		{"authorization", "auth", "authorization", "authentication"},
		{"cfg", "config", "configuration", "configure"},
	} {
		src := strings.NewReplacer("first", tc.first, "second", tc.second).Replace(source)
		for _, query := range []string{tc.word, tc.word + " " + tc.other} {
			t.Run(query, func(t *testing.T) {
				checkScoringModes(t, map[string]string{"journal.go": src}, query+" journal", func(t *testing.T, hits []SearchResult) {
					scores := map[string]float64{}
					for _, hit := range hits {
						scores[hit.SymbolName] = hit.Score
					}
					north, okNorth := scores["North"]
					south, okSouth := scores["South"]
					if !okNorth || !okSouth {
						t.Fatalf("missing comparison: %v", scores)
					}
					if query == tc.word {
						if north != south {
							t.Errorf("one word earned two matches: %v", scores)
						}
					} else if south <= north || hits[0].SymbolName != "South" {
						t.Errorf("second parameter should put South first: %v", scores)
					}
				})
			})
		}
	}
}

func TestSearchSharedAbbreviationCredit(t *testing.T) {
	// Measure the gain over the same name without a signature. Include
	// both orders and cases where the name must yield one of its options.
	const alt = searchAbbreviationTermWeight
	for _, tc := range []struct {
		query, name, params string
		gain                float64
	}{
		{"authentication authorization", "Probe", "auth", alt},
		{"authentication authorization", "Probe", "auth, auth", alt},
		{"authentication authorization", "Probe", "authorizations", 1},
		{"authentication authorization", "Probe", "authorizations, auth", 1 + alt},
		{"authentication authorization", "Probe", "authorized", alt},
		{"authentication authorization", "Probe", "authorization, auth", 1 + alt},
		{"authorization authentication", "Probe", "authentication, auth", 1 + alt},
		{"authentication authorization", "Authorization", "auth", alt},
		{"authentication authorization", "Authorized", "", 0},
		{"authentication authorization", "Authorizations", "auth", alt},
		{"authentication authorization", "Auth", "authentication", 1},
		{"authentication authorization", "Auth", "authorization", 1},
		{"authentication authorization", "Auth", "auth", 0},
		{"configuration configure", "Probe", "config, cfg", 2 * alt},
		{"configure configuration", "Probe", "cfg, config", 2 * alt},
		{"configuration configure", "Config", "cfg", alt},
		{"configuration configure", "Probe", "configuration, config", 1 + alt},
		{"configuration configure", "Probe", "configuration, cfg", 1},
		{"configuration configure", "Probe", "configurations", 1},
	} {
		t.Run(tc.query+"/"+tc.name+"/"+tc.params, func(t *testing.T) {
			for _, build := range []func(string) searchQuery{buildSearchQuery, buildSparseSearchQuery} {
				q := build(tc.query + " journal")
				symbol := SymbolRecord{Name: tc.name, Kind: "method"}
				alone, _ := symbolSearchScore(q, symbol)
				symbol.Signature = tc.name + "(" + tc.params + ")"
				got, signals := symbolSearchScore(q, symbol)
				if want := alone + searchSignatureWeight*tc.gain; math.Abs(got-want) > 1e-9 || slices.Contains(signals, "signature") != (tc.gain > 0) {
					t.Errorf("terms %v: score %g with %v, want %g", q.terms, got, signals, want)
				}
			}
		})
	}
}

func TestSearchSharedSpellingCountsNameOnce(t *testing.T) {
	for _, tc := range []struct {
		query, name string
		bonus       float64
	}{
		{"authentication authorization", "Authorizations", 3},
		{"configuration configure", "Configurations", 3},
		{"meters metered", "Meters", 6},
	} {
		q := buildSearchQuery(tc.query + " journal")
		base, _ := symbolSearchScore(q, SymbolRecord{Kind: "method", Name: "Probe"})
		got, _ := symbolSearchScore(q, SymbolRecord{Kind: "method", Name: tc.name})
		if got != base+tc.bonus {
			t.Errorf("%q via %s: bonus %g, want %g", tc.query, tc.name, got-base, tc.bonus)
		}
	}
}

func TestSearchWrittenWordsShareOneSpelling(t *testing.T) {
	for _, tc := range []struct{ first, other, name string }{
		{"auth", "authn", "Authn"},
		{"auth", "oauth", "OAuth"},
		{"meter", "meters", "Meters"},
	} {
		for _, build := range []func(string) searchQuery{buildSearchQuery, buildSparseSearchQuery} {
			for _, query := range []string{tc.first + " " + tc.other, tc.other + " " + tc.first} {
				q := build(query + " journal")
				base, _ := symbolSearchScore(q, SymbolRecord{Kind: "method", Name: "Probe"})
				sym := SymbolRecord{Kind: "method", Name: tc.name, Signature: tc.name + "()"}
				got, _ := symbolSearchScore(q, sym)
				if got != base+6 {
					t.Errorf("%q via %s: got %g name credit, want 6", query, tc.name, got-base)
				}
				r := SearchResult{Kind: sym.Kind, SymbolName: sym.Name}
				if coverage := searchNameTermCoverage(r, q, nil); coverage != 1.0/3 || searchNameCoversQuery(r, q) {
					t.Errorf("%q via %s: one token covered more than one of three words (%g)", query, tc.name, coverage)
				}
				sym.Signature = tc.name + "(" + tc.first + ")"
				withParam, _ := symbolSearchScore(q, sym)
				if withParam != base+6+searchSignatureWeight {
					t.Errorf("%q via %s: missing independent parameter, got %g", query, sym.Signature, withParam-base)
				}
			}
		}
	}
}

func TestSearchSymbolSpellingCredit(t *testing.T) {
	// One written word earns one signature match. An inferred spelling
	// can supply it when the literal is missing, even with two possible stems.
	for _, tc := range []struct {
		query, parameter string
		credit           float64
	}{
		{"height", "height", 1},
		{"radius", "radius", 1},
		{"meters", "meters", 1},
		{"meters", "meter", searchMorphologyWeight},
		{"meters", "meter, meters", 1},
		{"moving", "moving", 1},
		{"moving", "move", searchMorphologyWeight},
		{"folded", "folded", 1},
		{"folded", "fold", searchMorphologyWeight},
		{"authentication", "authentication", 1},
		{"authentication", "authentication, auth", 1},
		{"authentication", "auth", searchAbbreviationTermWeight},
		{"authentication", "author", 0},
		{"folded folding", "fold", searchMorphologyWeight},
		{"folded folding", "folded", 1},
		{"folded folding", "folded, fold", 1 + searchMorphologyWeight},
		{"folded folding", "folded, folding", 2},
		{"radius meters", "radius, meters", 2},
		{"meter meters", "meter, meters", 2},
	} {
		t.Run(tc.query+"/"+tc.parameter, func(t *testing.T) {
			q := buildSearchQuery(tc.query)
			symbol := SymbolRecord{Name: "Probe", Kind: "method"}
			base, _ := symbolSearchScore(q, symbol)
			symbol.Signature = "Probe(" + tc.parameter + ")"
			got, signals := symbolSearchScore(q, symbol)
			if want := base + searchSignatureWeight*tc.credit; got != want || slices.Contains(signals, "signature") != (tc.credit > 0) {
				t.Errorf("score %g with %v, want %g", got, signals, want)
			}
		})
	}
}

func TestSearchAlternateNameBeforeSignature(t *testing.T) {
	// The name is stronger evidence than a matching parameter, even if
	// the query's literal spelling occurs only in that parameter.
	for _, tc := range []struct {
		query searchQuery
		name  string
		word  string
	}{
		{buildSearchQuery("moving surface"), "Move", "moving"},
		{buildSearchQuery("authentication surface"), "Auth", "authentication"},
		{buildSparseSearchQuery("authentication surface"), "Auth", "authentication"},
	} {
		symbol := SymbolRecord{Name: tc.name, Kind: "method"}
		alone, _ := symbolSearchScore(tc.query, symbol)
		symbol.Signature = tc.name + "(" + tc.word + ")"
		together, signals := symbolSearchScore(tc.query, symbol)
		if together != alone || !slices.Contains(signals, "symbol-name") {
			t.Errorf("%q name %g, with parameter %g %v", tc.query.rawLower, alone, together, signals)
		}
	}
}

func TestSearchSparseWholeNameCredit(t *testing.T) {
	// Both passages supply the same words. The whole name should stay
	// ahead of one component plus a parameter, by less as coverage falls.
	df := map[string]int{"mend": 1, "torn": 1, "canvas": 1, "sail": 1}
	var previous float64
	for _, query := range []string{"mend torn", "mend torn canvas", "mend torn canvas sail"} {
		hits := []searchCandidate{
			{result: SearchResult{SymbolID: "a", Kind: "function", SymbolName: "Mend", Signature: "func Mend(size int)"}},
			{result: SearchResult{SymbolID: "b", Kind: "function", SymbolName: "MendLater", Signature: "func MendLater(torn int)"}},
		}
		q := buildSparseSearchQuery(query)
		for i := range hits {
			hits[i].termCounts, hits[i].docLength = searchTermCounts("mend torn canvas sail", q)
		}
		scoreSparseCandidates(hits, q, df, 1, 4)
		margin := hits[0].score - hits[1].score
		if margin <= 0 || previous > 0 && margin >= previous {
			t.Errorf("%q whole-name margin %g, previous %g", query, margin, previous)
		}
		previous = margin
	}
}

func TestSearchWholeNameSupport(t *testing.T) {
	q := buildSearchQuery("weave cotton ribbons")
	words := searchNameWords(q, map[string]int{"weave": 2, "cotton": 1, "ribbons": 2}, 2)
	discount := func(name, qualified, text string) float64 {
		c := searchCandidate{
			result:     SearchResult{SymbolName: name, QualifiedName: qualified, Kind: "method", Signals: []string{"symbol-name"}},
			termCounts: make(map[string]int),
		}
		addSearchTermCounts(c.termCounts, text, q, &c.inflected)
		c.scoreSymbol(q, SymbolRecord{Name: name, QualifiedName: qualified, Kind: "method"})
		return partialSearchNameDiscount(&c, q, words)
	}
	alone := discount("Weave", "", "weave")
	alternate := discount("Weave", "", "weave ribbon")
	literal := discount("Weave", "", "weave ribbons")
	both := discount("Weave", "", "weave cotton ribbons")
	if !(alone > alternate && alternate > literal && literal > both && both > 0) {
		t.Errorf("discounts for isolated, inflected, literal and both words: %g, %g, %g, %g", alone, alternate, literal, both)
	}
	if discount("Weave", "", "weave ribbons ribbons ribbon") != literal {
		t.Error("multiple spellings counted more than once")
	}
	if discount("Weave", "Cotton.Weave", "weave cotton") != discount("Weave", "Cotton.Weave", "weave") {
		t.Error("a word in the qualifier also counted as supporting text")
	}
	if discount("WeaveMore", "", "weave cotton ribbons") != discount("WeaveMore", "", "weave") {
		t.Error("an identifier component received whole-name credit")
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

func TestSearchPartialNameOutranksSignature(t *testing.T) {
	// Equal sparse passages. Moving a word from the parameter list to the
	// name should help, even in a description with several other words.
	df := map[string]int{"orchard": 1, "frost": 1, "ribbon": 1, "ledger": 1}
	for _, query := range []string{"orchard", "orchard frost", "orchard frost ribbon ledger"} {
		candidates := []searchCandidate{
			{result: SearchResult{SymbolID: "a", Kind: "function", SymbolName: "MeasureOrchard", Signature: "func MeasureOrchard(size int)"}},
			{result: SearchResult{SymbolID: "b", Kind: "function", SymbolName: "MeasureSize", Signature: "func MeasureSize(orchard int)"}},
		}
		scoreSparseCandidates(candidates, buildSparseSearchQuery(query), df, 1, 1)
		if named, parameter := candidates[0].score, candidates[1].score; named <= parameter {
			t.Errorf("%q scored a name match %v, want more than a parameter match %v", query, named, parameter)
		}
	}
}

func TestSearchNameSubjectIncludesIdentifierParts(t *testing.T) {
	// A qualifier does not become the subject just because the other
	// words are written together as an identifier.
	df := map[string]int{"orchard": 1, "frost": 1, "orchardfrost": 1, "ribbon": 1}
	score := func(query string) float64 {
		t.Helper()
		q := buildSearchQuery(query).withCorpusPresence(df)
		symbol := SymbolRecord{ID: "unit", Kind: "function", Name: "TieRibbon", StartLine: 1, EndLine: 1}
		c, ok := makeSearchCandidate(q, "units.go", "Go", []string{"func TieRibbon() {}"}, 1, 1, symbol, 1)
		if !ok {
			t.Fatalf("missing candidate for %q", query)
		}
		c.termCounts = nil // compare the name and subject signals alone
		candidates := []searchCandidate{c}
		scoreSearchCandidates(candidates, q, df, 1)
		return candidates[0].score
	}
	// Both names match one of two written words, so their proportional
	// bonuses are identical. Only the shorter query is half about ribbon.
	if compound, short := score("OrchardFrost ribbon"), score("orchard ribbon"); compound >= short {
		t.Errorf("incidental qualifier scored %v, want less than a subject match %v", compound, short)
	}
}

func TestSearchCoveringName(t *testing.T) {
	// A real two-file commit exercises the same target through both the
	// in-memory graph and the committed store, including a target with
	// no lexical match of its own.
	repo, cache := t.TempDir(), t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Fixture")
	git(t, repo, "config", "user.email", "fixture@local.invalid")
	write(t, repo, "units.go", `package sampler
// Add zest.
func Blend() int {return 2}
// Peel a foamy almond.
func Peel() int {return 1}
`)
	write(t, repo, "units_test.go", `package sampler
import "testing"
func TestFoamyAlmondSmoothie(t *testing.T) {
    if Blend() < 1 {t.Fail()}
}
func TestRaisinCake(t *testing.T) {
    if Peel() < 1 {t.Fail()}
}
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "test descriptions")
	checkFunctionLookup(t, repo, "Blend", "Peel")
	t.Setenv(searchStoreEnv, "1")
	for _, worktree := range []bool{true, false} {
		for _, query := range []string{"foamy almond smoothie", "foamy almond smoothie zest"} {
			response, err := SearchRepository(t.Context(), repo, "test", query, SearchOptions{
				Worktree: worktree, Profile: ProfileFull, IndexAllFiles: true, TopK: 10, CacheDir: cache,
			})
			if err != nil {
				t.Fatal(err)
			}
			if len(response.Results) == 0 {
				t.Fatalf("no results for %q", query)
			}
			first := response.Results[0]
			if first.SymbolName != "Blend" || !containsString(first.Signals, "test-name") || !containsString(first.Signals, "all-query-terms") {
				t.Errorf("worktree=%t %q first = %s %v, want all terms on Blend", worktree, query, first.SymbolName, first.Signals)
			}
			for _, r := range response.Results {
				if r.SymbolName == "Peel" && containsString(r.Signals, "test-name") {
					t.Errorf("borrowed a different test's name: %v", r.Signals)
				}
			}
		}
	}
}

func TestSearchCoveringNameUsesResolvedTargets(t *testing.T) {
	q := buildSearchQuery("foamy almond zest")
	symbols := []SymbolRecord{
		{ID: "test", Name: "TestFoamyAlmond", FilePath: "units_test.go", Kind: "function"},
		{ID: "helper", Name: "FoamyHelper", FilePath: "units_test.go", Kind: "function"},
		{ID: "other", Name: "Almond", FilePath: "units.go", Kind: "function"},
		{ID: "known", Name: "Blend", FilePath: "units.go", Kind: "function"},
		{ID: "decoy", Name: "Peel", FilePath: "units.go", Kind: "function"},
		{ID: "async", Name: "should_foamy_almond", FilePath: "src/tests/mod.rs", Kind: "function"},
	}
	index, err := indexSearchSymbols(t.Context(), symbols, nil)
	if err != nil {
		t.Fatal(err)
	}
	candidates := make([]searchCandidate, len(symbols))
	for i, s := range symbols {
		candidates[i].result = SearchResult{SymbolID: s.ID, SymbolName: s.Name, Kind: s.Kind, FilePath: s.FilePath}
		candidates[i].termCounts = map[string]int{"zest": 1}
		if i < 3 || s.ID == "async" {
			candidates[i].result.Signals = []string{"symbol-name"}
		}
	}
	edge := func(from, kind, resolution, to string) RelationRecord {
		return RelationRecord{FromID: from, ToID: to, Type: kind, Resolution: resolution, TargetKind: "symbol"}
	}
	support := edge("helper", "TESTS", "exact", "decoy")
	support.Evidence = []Evidence{{Kind: TestSupportEvidenceKind}}
	marker := edge("test", "TESTS", "exact", "decoy")
	marker.TargetKind = "file"
	marker.Evidence = []Evidence{{Kind: TestScopeEvidenceKind}}
	asyncMarker := support
	asyncMarker.FromID, asyncMarker.TargetKind = "async", "file"
	edges := []RelationRecord{
		support, marker,
		edge("test", "CALLS", "package", "known"),
		edge("test", "TESTS", "package", "known"),
		edge("test", "CALLS", "name_only", "decoy"),
		edge("test", "TESTS", "name_only", "decoy"),
		edge("test", "TESTS", "", "decoy"),
		edge("test", "ASYNC_CALLS", "unknown", "decoy"),
		edge("test", "CALLS", "exact", "missing"),
		edge("test", "IMPORTS", "exact", "decoy"),
		edge("test", "CALLS", "exact", "helper"),
		edge("helper", "CALLS", "exact", "decoy"),
		edge("other", "CALLS", "exact", "decoy"),
		edge("async", "ASYNC_CALLS", "exact", "decoy"),
		asyncMarker, // Even when the support marker follows the call.
	}
	got := addSearchTestNames(t.Context(), candidates, q, edges, index, nil, nil, nil, SearchOptions{})
	for _, c := range got {
		want := 0
		if c.result.SymbolID == "known" {
			want = 1
		}
		if c.termCounts["foamy"] != want || c.termCounts["almond"] != want || c.termCounts["zest"] != 1 ||
			containsString(c.result.Signals, "test-name") != (want > 0) {
			t.Errorf("credit for %s = %v %v", c.result.SymbolID, c.termCounts, c.result.Signals)
		}
	}
}

func TestSearchInlineTestEvidence(t *testing.T) {
	files := map[string]string{"units.rs": `pub fn polish() -> i32 { 1 }
pub fn trim() -> i32 { 2 }
#[cfg(test)]
mod tests {
    use super::{polish, trim};
    #[test]
    fn foamy_almond() { assert_eq!(polish(), 1); }
    fn foamy_helper() -> i32 { trim() }
}
`}
	checkScoringModes(t, files, "foamy", func(t *testing.T, hits []SearchResult) {
		var found bool
		for _, hit := range hits {
			if containsString(hit.Signals, "test-name") {
				if hit.SymbolName != "polish" || !containsString(hit.Signals, "all-query-terms") {
					t.Errorf("unexpected evidence for %s: %v", hit.SymbolID, hit.Signals)
				}
				found = true
			}
		}
		if !found {
			t.Error("inline test did not describe polish")
		}
	})
}

func TestSearchHelperIsNotACoveringTest(t *testing.T) {
	files := map[string]string{
		"units.go": "package sampler\nfunc Polish() int { return 1 }\nfunc Trim() int { return 3 }\n",
		"units_test.go": `package sampler
import "testing"
func FoamyAlmondContest() int { return Polish() }
func TestRaisinPudding(t *testing.T) { if Trim() < 1 { t.Fail() } }
`,
	}
	for _, query := range []string{"foamy almond", "raisin pudding"} {
		t.Run(query, func(t *testing.T) {
			checkScoringModes(t, files, query, func(t *testing.T, hits []SearchResult) {
				var found bool
				for _, hit := range hits {
					if hit.SymbolName == "Polish" && containsString(hit.Signals, "all-query-terms") {
						t.Errorf("helper supplied all terms to %s", hit.SymbolID)
					}
					if containsString(hit.Signals, "test-name") {
						if hit.SymbolName != "Trim" {
							t.Errorf("helper credited %s", hit.SymbolID)
						}
						found = true
					}
				}
				if found != (query == "raisin pudding") {
					t.Errorf("test evidence for %q = %t", query, found)
				}
			})
		})
	}
}

func TestSearchExplicitSupportIsNotATest(t *testing.T) {
	files := map[string]string{
		"Cargo.toml":       "[package]\nname=\"sampler\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
		"src/lib.rs":       "pub fn polish() -> i32 { 1 }\npub fn trim() -> i32 { 3 }\n#[cfg(test)]\nmod tests;\n",
		"src/tests/mod.rs": "#![cfg(test)]\nuse crate::{polish, trim};\nfn should_foam_almond() -> i32 { polish() }\n#[test]\nfn raisin_pudding() { assert_eq!(trim(), 3); }\n",
	}
	for _, query := range []string{"foam almond", "raisin", "raisin pudding", "raisin_pudding"} {
		t.Run(query, func(t *testing.T) {
			checkScoringModes(t, files, query, func(t *testing.T, hits []SearchResult) {
				if query == "raisin_pudding" {
					// Main surfaces the production callee before its test.
					if hits[0].SymbolID != "local/sample:Rust:src/lib.rs:function:trim" || !containsString(hits[0].Signals, "graph:calls") ||
						len(hits) < 2 || hits[1].SymbolName != query || !containsString(hits[1].Signals, "exact-symbol") {
						t.Errorf("changed direct lookup for %q: %v", query, hits)
					}
				}
				var real bool
				for _, hit := range hits {
					if hit.SymbolName == "polish" && containsString(hit.Signals, "all-query-terms") {
						t.Errorf("support code supplied all terms to %s", hit.SymbolID)
					}
					if containsString(hit.Signals, "test-name") {
						if hit.SymbolName != "trim" {
							t.Errorf("support code credited %s", hit.SymbolID)
						}
						real = true
					}
				}
				if real != (query == "raisin" || query == "raisin pudding") {
					t.Errorf("covering test evidence for %q = %t", query, real)
				}
			})
		})
	}
}

func TestSearchDirectTestCaller(t *testing.T) {
	for _, tc := range []struct {
		path, kind, name string
		want             bool
	}{
		{"units_test.go", "function", "TestFoam", true},
		{"units_test.go", "function", "Test_foam", true},
		{"units_test.go", "function", "Test9", true},
		{"units_test.go", "function", "TestΩ", true},
		{"units_test.go", "function", "Testω", false},
		{"units_test.go", "function", "Testimony", false},
		{"units_test.go", "function", "TestMain", false},
		{"units_test.go", "method", "TestFoam", false},
		{"units.go", "function", "TestFoam", false},
		{"test_units.py", "function", "test_foam", true},
		{"test_units.py", "function", "foam_contest", false},
		{"units.spec.ts", "function", "foamTest", true},
		{"units.spec.ts", "function", "FoamyAlmondContest", false},
	} {
		r := SearchResult{FilePath: tc.path, Kind: tc.kind, SymbolName: tc.name}
		if got := searchDirectTestCaller(r); got != tc.want {
			t.Errorf("%s %s %s: got %t, want %t", tc.path, tc.kind, tc.name, got, tc.want)
		}
	}
}

func TestSearchDeclarationInflectionIsNotBodyEvidence(t *testing.T) {
	q := buildSearchQuery("parcel label")
	symbol := SymbolRecord{ID: "work", Kind: "function", Name: "LabelParcels", StartLine: 1, EndLine: 1}
	for _, tc := range []struct {
		body string
		want int
	}{
		{"", 0},
		{"print(parcels)", 1},
		{"LabelParcels()", 1},
	} {
		lines := []string{"func LabelParcels() { " + tc.body + " }"}
		c, ok := makeSearchCandidate(q, "units.go", "Go", lines, 1, 1, symbol, 1)
		if !ok || !searchResultHasSignal(c.result, "symbol-name") ||
			c.inflected["parcel"] != tc.want || c.termCounts["parcel"] != tc.want {
			t.Errorf("body %q: signals %v, counts %v, inflections %v", tc.body, c.result.Signals, c.termCounts, c.inflected)
		}
	}
}

func TestSearchFunctionEvidenceByProfile(t *testing.T) {
	// Separate files keep even the deep lexical windows independent.
	// Only Fold has a literal match. Bind needs the plural in its body
	// and Stamp needs the name of the test that calls it.
	repo := t.TempDir()
	write(t, repo, "fold.go", "package book\nfunc Fold() string { return \"vellum\" }\n")
	write(t, repo, "bind.go", "package book\nfunc Bind() string { return \"stories\" }\n")
	write(t, repo, "stamp.go", "package book\nfunc Stamp() int { return 1 }\n")
	write(t, repo, "stamp_test.go", `package book
import "testing"
func TestVellum(t *testing.T) { if Stamp() == 0 { t.Fail() } }
`)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFull} {
		for _, deep := range []bool{false, true} {
			response, err := SearchRepository(t.Context(), repo, "test", "story vellum", SearchOptions{
				Worktree: true, Profile: profile, Deep: deep, IndexAllFiles: true, TopK: defaultSearchTopK + 1,
			})
			if err != nil {
				t.Fatal(err)
			}
			var literal, inflected, viaTest bool
			for _, hit := range response.Results {
				literal = literal || hit.FilePath == "fold.go"
				inflected = inflected || hit.FilePath == "bind.go"
				if searchResultHasSignal(hit, "test-name") {
					if hit.SymbolName != "Stamp" || profile == ProfileSyntaxOnly {
						t.Errorf("%s deep=%t: unexpected test-name credit for %s", profile, deep, hit.SymbolName)
					}
					viaTest = true
				}
			}
			full := profile == ProfileFull
			if !literal || inflected != full || viaTest != full {
				t.Errorf("%s deep=%t: literal=%t inflected=%t via test=%t", profile, deep, literal, inflected, viaTest)
			}
		}
	}
}

func TestSearchFunctionInflections(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Fixture")
	git(t, repo, "config", "user.email", "fixture@local.invalid")
	write(t, repo, "units.go", `package sampler

// Assemble the crates.
func Pack() {}

// Identify the category.
func Label() {}

func Spin() string {return "batches"}
func Record() string {return "story"}
func Wrong() string {return "storyboard crateyard batchwork"}
`)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "word forms")
	checkFunctionLookup(t, repo, "Pack", "Label", "Spin", "Record", "Wrong")
	cache := t.TempDir()
	// Force the Git index path with more files than the index budget. The literal
	// "stories" and the older stem "storie" occur nowhere in the file.
	write(t, repo, "noise.go", "package sampler\nfunc Other() {}\n")
	git(t, repo, "add", "noise.go")
	indexed, err := SearchRepository(t.Context(), repo, "test", "stories", SearchOptions{
		Worktree: true, Profile: ProfileFull, MaxIndexedFiles: 1, minGitGrepFilesForTest: 1,
	})
	if err != nil {
		t.Fatal(err)
	}
	if indexed.Stats.PreselectionBackend != "git-index-grep+go-content" ||
		len(indexed.Results) == 0 || indexed.Results[0].SymbolName != "Record" {
		t.Errorf("Git index missed the inflection: %s, %d results", indexed.Stats.PreselectionBackend, len(indexed.Results))
	}
	for _, tc := range []struct{ query, name string }{
		{"crate", "Pack"},
		{"categories", "Label"},
		{"batch", "Spin"},
		{"stories", "Record"},
	} {
		t.Run(tc.query, func(t *testing.T) {
			for _, worktree := range []bool{true, false} {
				response, err := SearchRepository(t.Context(), repo, "test", tc.query, SearchOptions{
					Worktree: worktree, Profile: ProfileFull, TopK: 5, CacheDir: cache,
				})
				if err != nil {
					t.Fatal(err)
				}
				if len(response.Results) == 0 {
					t.Errorf("worktree=%t no result for %s", worktree, tc.name)
					continue
				}
				first := response.Results[0]
				if first.SymbolName != tc.name || !containsString(first.Signals, "body") {
					t.Errorf("worktree=%t first = %s %v, want %s", worktree, first.SymbolName, first.Signals, tc.name)
				}
				for _, r := range response.Results {
					if r.SymbolName == "Wrong" && containsString(r.Signals, "body") {
						t.Errorf("substring counted as a word for %s", tc.query)
					}
				}
			}
		})
	}
}

func TestSearchTextUsesNameInflections(t *testing.T) {
	for _, tc := range []struct{ query, text string }{
		{"crate", "crates"}, {"crates", "crate"},
		{"batch", "batches"}, {"batches", "batch"},
		{"story", "stories"}, {"stories", "story"},
		{"category", "Category"}, {"class", "classes"}, {"berry", "berries"},
		{"batch", "batchwork"}, {"story", "storyboard"},
		{"glas", "glass"}, {"car", "scarves"},
	} {
		q := buildSearchQuery(tc.query)
		counts, length := searchTermCounts(tc.text, q)
		want := 0
		if searchNameTokenMatchesTerm(searchTokenVariants(tc.text), tc.query) {
			want = 1
		}
		if counts[tc.query] != want || length != 1 {
			t.Errorf("%q in %q: counts %v, length %d, want %d hit on the query word", tc.query, tc.text, counts, length, want)
		}
	}
}

func TestSearchInflectionFileCounts(t *testing.T) {
	paths := []string{"story.go", "stories.go", "unrelated.go", "match.go"}
	files := map[string]string{"unrelated.go": "storyboard", "match.go": "storyboard story"}
	options := SearchOptions{ContextLines: 1, MaxRegionLines: 5, MaxSnippetLines: 3}
	for _, single := range []bool{true, false} {
		tracker := &searchContentReadTracker{read: func(path string) (string, bool) { return files[path], true }}
		scan, err := scanSearchFiles(t.Context(), buildSearchQuery("stories"), paths, nil, nil,
			&searchSymbolIndex{}, nil, options, tracker.Read, tracker, single)
		if err != nil {
			t.Fatal(err)
		}
		// The body in match.go and the literal stories.go path count.
		// Neither an inflected path nor a substring is another document.
		if scan.contentDF["stories"] != 1 || scan.fileDF["stories"] != 2 {
			t.Errorf("single=%t: content %v, files %v", single, scan.contentDF, scan.fileDF)
		}
	}
}

func TestSearchWrittenWordFrequencies(t *testing.T) {
	for _, tc := range []struct {
		word, text string
		want       bool
	}{
		{"item", "itemized", false}, {"item", "items", true},
		{"café", "caféteria", false}, {"cafe", "café", true},
		{"story", "history", false}, {"story", "history readStory", true},
		{"story", "storyboard stories", true}, {"stories", "storiesbook", false},
	} {
		q := buildSearchQuery(tc.word)
		matcher := newSearchQueryTermMatcher(q)
		hits := matcher.matchFile("unit.go", tc.text, true)
		counts, _ := searchTermCounts(tc.text, q)
		i := slices.Index(q.terms, tc.word)
		if i < 0 || hits[i] != tc.want || hits[i] != (counts[tc.word] > 0) {
			t.Errorf("%q in %q: hits %v, terms %v, counts %v, want %t", tc.word, tc.text, hits, q.terms, counts, tc.want)
		}
	}
	q := buildSearchQuery("harbor story")
	hits := newSearchQueryTermMatcher(q).matchFile("storyboard.go", "storyboard.go", false)
	if i := slices.Index(q.terms, "story"); i < 0 || !hits[i] {
		t.Errorf("lost literal path evidence: %v", hits)
	}
}

func TestSearchCodeInflectionsRespectProse(t *testing.T) {
	paths := []string{"guide.md", "units.go", "notes.rst"}
	files := map[string]string{"guide.md": "story", "units.go": "// story", "notes.rst": "stories"}
	options := SearchOptions{ContextLines: 1, MaxRegionLines: 5, MaxSnippetLines: 3}
	// Only the source comment and the literal plural in the notes count.
	// Prose has its own word-family rules when selecting a parent document.
	for _, single := range []bool{true, false} {
		tracker := &searchContentReadTracker{read: func(path string) (string, bool) { return files[path], true }}
		scan, err := scanSearchFiles(t.Context(), buildSearchQuery("stories"), paths, nil, nil,
			&searchSymbolIndex{}, nil, options, tracker.Read, tracker, single)
		if err != nil {
			t.Fatal(err)
		}
		if scan.contentDF["stories"] != 2 || scan.fileDF["stories"] != 2 {
			t.Errorf("single=%t: content %v, files %v", single, scan.contentDF, scan.fileDF)
		}
	}
	for _, path := range paths {
		lines := []string{files[path]}
		dense, _ := candidatesForFile(t.Context(), buildSearchQuery("stories"), path, "", lines, nil, options)
		sparse, _, _ := sparseCandidatesForFile(buildSparseSearchQuery("stories"), path, "", lines, options)
		for _, hits := range [][]searchCandidate{dense, sparse} {
			got := len(hits) > 0 && hits[0].termCounts["stories"] > 0
			if want := path != "guide.md"; got != want {
				t.Errorf("%s: credited stories = %t, want %t", path, got, want)
			}
		}
	}
}

func TestSearchInflectionPresence(t *testing.T) {
	for _, word := range []string{"stories", "story"} {
		t.Run(word, func(t *testing.T) { checkSearchWordPresence(t, word) })
	}
}

func checkSearchWordPresence(t *testing.T, word string) {
	t.Helper()
	var absentScore float64
	for _, tc := range []struct {
		word string
		want int
	}{
		{"casebook", 0}, {"storyboard", 0}, {"storiesbook", 0}, {"backstory", 0},
		{"story", 1}, {"stories", 1}, {"readStory", 1}, {"storyboard stories", 1},
	} {
		repo := t.TempDir()
		write(t, repo, "unit.go", "package sampler\n// "+tc.word+"\nfunc HarborWatch() {}\n")
		var df map[string]int
		response, err := SearchRepository(t.Context(), repo, "test", "harbor "+word, SearchOptions{
			Worktree: true, Profile: ProfileFull, IndexAllFiles: true, TopK: 10, DisableCache: true,
			idfObserver: func(got map[string]int, _ int, _ bool) { df = got },
		})
		if err != nil {
			t.Fatal(err)
		}
		if len(response.Results) == 0 || response.Results[0].SymbolName != "HarborWatch" || df["harbor"] != 1 {
			t.Fatalf("lost HarborWatch with %q, frequencies %v", tc.word, df)
		}
		hit := response.Results[0]
		if df[word] != tc.want {
			t.Errorf("%s in %q has frequency %d, want %d", word, tc.word, df[word], tc.want)
		}
		if tc.want == 1 && !containsString(hit.Signals, "all-query-terms") {
			t.Errorf("incomplete evidence for %q: %v", tc.word, hit.Signals)
		}
		if tc.word == "casebook" {
			absentScore = hit.Score
		}
		if tc.want == 0 && (hit.Score != absentScore || !containsString(hit.Signals, "all-query-terms")) {
			t.Errorf("absent word diluted %q: score %g, want %g with all terms, got %v", tc.word, hit.Score, absentScore, hit.Signals)
		}
	}
}

func TestSearchSparseInflections(t *testing.T) {
	lines := []string{"package sampler", "// Count crates.", `func Record() string { return "story" }`}
	options := SearchOptions{MaxRegionLines: 8, MaxSnippetLines: 1}
	for _, tc := range []struct {
		query, file string
		focus       int
	}{
		{"crate", "units.go", 2}, {"stories", "story.go", 3}, {"story", "units.go", 3},
	} {
		q := buildSparseSearchQuery(tc.query)
		hits, _, _ := sparseCandidatesForFile(q, tc.file, "Go", lines, options)
		if len(hits) != 1 || hits[0].termCounts[tc.query] != 1 || hits[0].result.FocusLine != tc.focus {
			t.Errorf("%q expected one sparse match on line %d, got %v", tc.query, tc.focus, hits)
		}
	}
	// Without the body match only the literal path word earns a hit.
	for _, query := range []string{"stories", "story"} {
		hits, _, _ := sparseCandidatesForFile(buildSparseSearchQuery(query), "story.go", "Go",
			[]string{"// storyboard"}, options)
		want := 0
		if query == "story" {
			want = 1
		}
		if len(hits) != want || (want == 1 && !containsString(hits[0].result.Signals, "path")) {
			t.Errorf("path hit for %q = %v", query, hits)
		}
	}
	// Model a shorter sparse term list without building a query up to its cap.
	q := buildSparseSearchQueryExpanded("crates", buildSearchQuery("crates stories"))
	if counts, _ := sparseSearchTermCounts("story", q); len(counts) != 0 {
		t.Errorf("credited a term outside the sparse query: %v", counts)
	}
}

func TestSearchExactDeclarationSparseWindows(t *testing.T) {
	// Preselection sees the plural before the index reveals that this
	// query names a declaration. Its literal hit must set the focus.
	opts := SearchOptions{MaxRegionLines: 5, MaxSnippetLines: 1}
	q := buildSparseSearchQuery("story crate")
	lines := []string{"// stories crates", "func Story() {}"}
	mixed, _, _ := sparseCandidatesForFile(q, "work.go", "Go", lines, opts)
	only, _, _ := sparseCandidatesForFile(q, "other.go", "Go", lines[:1], opts)
	if len(mixed) != 1 || len(only) != 1 || only[0].inflected["story"] == 0 {
		t.Fatal("descriptive lookup lost the alternate spelling")
	}
	if mixed[0].result.FocusLine != 1 {
		t.Fatal("control must favor the two inflections before the exact lookup")
	}
	df := map[string]int{"story": 2, "crate": 2}
	got := literalSparseWindows(append(mixed, only...), df, opts.MaxSnippetLines)
	want, _, _ := sparseCandidatesForFile(q.literalWindows(), "work.go", "Go", lines, opts)
	if len(got) != 1 || len(want) != 1 || df["story"] != 1 || df["crate"] != 0 || len(got[0].inflected) != 0 ||
		!maps.Equal(got[0].termCounts, want[0].termCounts) || got[0].result.FocusLine != 2 || got[0].result.SnippetStartLine != 2 {
		t.Errorf("preselected %v vs direct %v, df %v", got, want, df)
	}
}

func TestSearchMethodDocumentInsideContainer(t *testing.T) {
	// The class is split for display. Its last window falls inside coat,
	// which also gets its own complete lexical document.
	source := `export class Kiln {
  /** Cobalt
      pigment
      requires gradual heat
   */
  coat() {
    const paint = 'saffron';
` + strings.Repeat("    this.spin();\n", 95) + `    return 'stoneware';
  }
  spin() {}
}
`
	repo := t.TempDir()
	write(t, repo, "kiln.ts", source)
	checkFunctionLookup(t, repo, "coat", "spin")
	for _, prefix := range []string{"/* detached */\n\n", "other(); /* trailing */\n", "/* earlier */\nother();\n*/\n"} {
		lines := strings.Split(prefix+"coat() {}", "\n")
		docs := searchFunctionDocs{lines: lines, language: "TypeScript"}
		if got := docs.functionStart(t.Context(), len(lines), 0); got != len(lines) {
			t.Errorf("claimed unrelated lines after %q, got start %d", prefix, got)
		}
	}
	lines := strings.Split(strings.TrimSuffix(source, "\n"), "\n")
	symbols := []SymbolRecord{
		{ID: "outer", Kind: "class", Name: "Kiln", StartLine: 1, EndLine: len(lines)},
		{ID: "inner", Kind: "method", Name: "coat", StartLine: 6, EndLine: len(lines) - 2},
	}
	pool, _ := candidatesForFile(t.Context(), buildSearchQuery("saffron stoneware"), "kiln.ts", "TypeScript", lines, symbols,
		SearchOptions{ContextLines: 2, MaxRegionLines: 20, MaxSnippetLines: 5})
	methods := 0
	for _, c := range pool {
		if c.result.SymbolID == "inner" {
			methods++
		}
	}
	if methods != 1 {
		t.Errorf("got %d lexical documents for one method before selection", methods)
	}
	for _, query := range []string{"saffron stoneware", "cobalt pigment stoneware"} {
		results := queryFunctionFixture(t, repo, query)
		hits := 0
		for _, r := range results {
			if r.SymbolName != "coat" || !containsString(r.Signals, "body") {
				continue
			}
			hits++
			if !containsString(r.Signals, "all-query-terms") {
				t.Errorf("%q scored a fragment of coat at %d-%d: %v", query, r.StartLine, r.EndLine, r.Signals)
			}
		}
		if hits != 1 || results[0].SymbolName != "coat" {
			t.Errorf("%q got %d body hits on coat, want one at rank 1", query, hits)
		}
	}
}

// The singular can be both an inferred query stem and a spelling of the
// written plural. Neither route is a second, independent piece of evidence.
func TestSearchInflectionCredit(t *testing.T) {
	for _, tc := range []struct{ word, alternate string }{
		{"lanterns", "lantern"}, // also a generated stem
		{"lantern", "lanterns"},
		{"poppies", "poppy"}, // not a generated stem
	} {
		for _, deep := range []bool{false, true} {
			mode := "body"
			if deep {
				mode = "sparse"
			}
			t.Run(tc.word+"/"+mode, func(t *testing.T) {
				query := tc.word + " meadow"
				q := buildSearchQuery(query)
				if deep {
					q = buildSparseSearchQuery(query)
				}
				df := map[string]int{tc.word: 1, tc.alternate: 1, "meadow": 1}
				score := func(a, b string) float64 {
					t.Helper()
					lines := []string{"// meadow " + a + " " + b}
					opts := SearchOptions{MaxRegionLines: 1, MaxSnippetLines: 1}
					if deep {
						c, n, size := sparseCandidatesForFile(q, "sample.go", "Go", lines, opts)
						if len(c) != 1 {
							t.Fatalf("missing sparse match for %v", lines)
						}
						scoreSparseCandidates(c, q, df, n, size)
						return c[0].score
					}
					c, ok := makeSearchDocument(q, "sample.go", "Go", lines, 1, 1, SymbolRecord{}, opts, nil)
					if !ok {
						t.Fatalf("missing match for %v", lines)
					}
					hits := []searchCandidate{c}
					scoreSearchCandidates(hits, q, df, 1)
					if a != "oak" && !searchResultHasSignal(hits[0].result, "all-query-terms") {
						t.Errorf("incomplete match for %v", lines)
					}
					return hits[0].score
				}
				twice, literal := score(tc.word, tc.word), score(tc.word, "oak")
				mixed := score(tc.word, tc.alternate)
				alternate, repeated := score(tc.alternate, "oak"), score(tc.alternate, tc.alternate)
				miss := score("oak", "ash")
				if !(twice > literal && literal == mixed && mixed > alternate && alternate == repeated && repeated > miss) {
					t.Errorf("scores: two literals %g, literal %g, mixed %g, alternate %g, repeated alternate %g, absent %g",
						twice, literal, mixed, alternate, repeated, miss)
				}
			})
		}
	}
}

func TestSearchLiteralBeforeInflection(t *testing.T) {
	checkScoringModes(t, map[string]string{
		"one.go": "package sample\n// lantern lantern lantern meadow\nfunc Polish() {}\n",
		"two.go": "package sample\n// lanterns meadow\nfunc Ignite() {}\n",
	}, "lanterns meadow", func(t *testing.T, hits []SearchResult) {
		if hits[0].SymbolName != "Ignite" {
			t.Errorf("wanted the literal comment first, got %s", hits[0].SymbolName)
		}
		for _, hit := range hits {
			if hit.SymbolName == "Polish" && searchResultHasSignal(hit, "body") {
				return
			}
		}
		t.Error("lost inflection-only evidence")
	})
}

// Both names cover one word and both documents cover the whole query.
// Swapping only the file frequencies should swap the more informative name.
func TestSearchNameCoverageDistinguishesSpecificWords(t *testing.T) {
	for _, deep := range []bool{false, true} {
		query := "wicker basket handle"
		q := buildSearchQuery(query)
		if deep {
			q = buildSparseSearchQuery(query)
		}
		for _, rare := range []string{"wicker", "basket", ""} {
			df := map[string]int{"wicker": 6, "basket": 6, "handle": 6}
			if rare != "" {
				df[rare] = 1
			}
			var candidates []searchCandidate
			for _, name := range []string{"Wicker", "Basket"} {
				r := SearchResult{SymbolName: name, SymbolID: name, Kind: "function"}
				c := searchCandidate{result: r, termCounts: map[string]int{"wicker": 1, "basket": 1, "handle": 1}, docLength: 3}
				if !deep {
					c.baseScore, c.result.Signals = c.scoreSymbol(q, SymbolRecord{Name: name, Kind: r.Kind})
				}
				candidates = append(candidates, c)
			}
			if deep {
				scoreSparseCandidates(candidates, q, df, 6, 18)
			} else {
				scoreSearchCandidates(candidates, q, df, 6)
			}
			wicker, basket := candidates[0].score, candidates[1].score
			if rare == "wicker" && wicker <= basket || rare == "basket" && basket <= wicker || rare == "" && wicker != basket {
				t.Errorf("deep=%t, rare word %q: Wicker %g, Basket %g", deep, rare, wicker, basket)
			}
		}
	}
}

func TestSearchRepeatedEvidenceOutsidePassage(t *testing.T) {
	df := map[string]int{"coral": 1, "reef": 1, "diver": 1}
	q := buildSearchQuery("coral reef diver").withCorpusPresence(df)
	gap := strings.Repeat("step()\n", 40)
	var candidates []searchCandidate
	for _, extra := range []string{"step", "coral", "reef"} {
		// Replace a word without changing the size of the function. A
		// repeated hit must not make the original passage less relevant.
		lines := strings.Split("func Gather() {\n"+gap+extra+"()\n"+gap+"coral()\nreef()\ndiver()\n"+gap+"}", "\n")
		symbol := SymbolRecord{ID: "unit", Name: "Gather", Kind: "function", StartLine: 1, EndLine: len(lines)}
		c, ok := makeSearchDocument(q, "sample.go", "Go", lines, 1, len(lines), symbol,
			SearchOptions{MaxRegionLines: 12, MaxSnippetLines: 3}, nil)
		if !ok || c.result.Snippet != "coral()\nreef()\ndiver()" {
			t.Fatalf("missing passage for %s: %q", extra, c.result.Snippet)
		}
		candidates = append(candidates, c)
	}
	scoreSearchCandidates(candidates, q, df, 1)
	for _, c := range candidates[1:] {
		if c.score <= candidates[0].score {
			t.Errorf("extra hit lowered score from %g to %g (length %d to %d)", candidates[0].score, c.score, candidates[0].docLength, c.docLength)
		}
	}
}

func TestSearchInflectionIsNotExactCode(t *testing.T) {
	q := buildSearchQuery("LANTERNS")
	for _, text := range []string{"lantern", "lanterns"} {
		c, ok := makeSearchCandidate(q, "sample.go", "Go", []string{"// " + text}, 1, 1, SymbolRecord{}, 1)
		if !ok {
			t.Fatalf("missing match for %s", text)
		}
		hits := []searchCandidate{c}
		scoreSearchCandidates(hits, q, map[string]int{"lanterns": 1, "lantern": 1}, 1)
		if got := searchResultHasSignal(hits[0].result, "exact-code-token"); got != (text == "lanterns") {
			t.Errorf("exact-code-token for %s: %t", text, got)
		}
	}
}

func TestSearchInflectionBeforeLiteralPassage(t *testing.T) {
	// The first context is much denser than the second. All documents
	// contain the same literal match at the end.
	q := buildSearchQuery("lanterns")
	gap := strings.Repeat("step()\n", 20)
	var candidates []searchCandidate
	for _, word := range []string{"other", "lantern", "lanterns"} {
		lines := strings.Split("func Carry() {\n// "+word+" "+strings.Repeat("filler ", 90)+"\n"+gap+"lanterns()\n}", "\n")
		symbol := SymbolRecord{ID: "unit", Name: "Carry", Kind: "function", StartLine: 1, EndLine: len(lines)}
		c, ok := makeSearchCandidate(q, "sample.go", "Go", lines, 1, len(lines), symbol, 3)
		if !ok || !strings.Contains(c.result.Snippet, "lanterns()") {
			t.Fatalf("lost the later passage for %s: %q", word, c.result.Snippet)
		}
		candidates = append(candidates, c)
	}
	scoreSearchCandidates(candidates, q, map[string]int{"lanterns": 1, "lantern": 1}, 1)
	base, mixed, repeated := candidates[0].score, candidates[1].score, candidates[2].score
	if base != mixed || repeated <= base {
		t.Errorf("literal %g, with distant alternate %g, with distant literal %g", base, mixed, repeated)
	}
}

func TestSearchSparseFocusKeepsLiteralSymbol(t *testing.T) {
	q := buildSparseSearchQuery("lanterns meadow")
	for _, order := range [][]string{{"Polish", "Ignite"}, {"Ignite", "Polish"}} {
		var lines []string
		var symbols []SymbolRecord
		for i, name := range order {
			body := "lanterns meadow"
			if name == "Polish" {
				body = "lantern lantern lantern meadow"
			}
			lines = append(lines, "func "+name+"() string { return \""+body+"\" }")
			symbols = append(symbols, SymbolRecord{ID: name, Name: name, Kind: "function", StartLine: i + 1, EndLine: i + 1})
		}
		hits, _, _ := sparseCandidatesForFile(q, "sample.go", "Go", lines, SearchOptions{MaxRegionLines: 2, MaxSnippetLines: 1})
		if len(hits) != 1 {
			t.Fatalf("expected one sparse window, got %d", len(hits))
		}
		attachSparseCandidateSymbols(hits, map[string][]SymbolRecord{"sample.go": symbols})
		r := hits[0].result
		if r.SymbolID != "Ignite" || r.FocusLine != r.SymbolStartLine {
			t.Errorf("order %v attached window to %q at line %d", order, r.SymbolID, r.FocusLine)
		}
	}
}

func TestSearchSplitContainerEvidence(t *testing.T) {
	// The chosen method displays its last passage. An earlier class
	// window would expand to the same method at its focus line.
	member := searchCandidate{
		result: SearchResult{FilePath: "sample.ts", Kind: "method", SymbolID: "pack", SymbolStartLine: 4, SymbolEndLine: 105,
			StartLine: 26, EndLine: 105, FocusLine: 104},
		termCounts: map[string]int{"velvet": 1, "curtain": 1},
		inflected:  searchInflectionHits{"curtain": 1},
	}
	for _, tc := range []struct {
		name   string
		focus  int
		signal string
		word   string
		want   bool
	}{
		{"member body", 5, "body", "velvet", true},
		{"outside the method", 2, "body", "velvet", false},
		{"independent word", 5, "body", "silk", false},
		{"independent spelling", 5, "body", "curtain", false},
		{"class name", 5, "symbol-name", "velvet", false},
		{"class signature", 5, "signature", "velvet", false},
	} {
		container := searchCandidate{
			result: SearchResult{FilePath: "sample.ts", Kind: "class", SymbolID: "cabin", SymbolStartLine: 1, SymbolEndLine: 120,
				StartLine: 1, EndLine: 12, FocusLine: tc.focus, Signals: appendUnique([]string{"body"}, tc.signal)},
			termCounts: map[string]int{tc.word: 1},
		}
		if got := overlapsSelected(container, []searchCandidate{member}); got != tc.want {
			t.Errorf("%s: overlap = %t, want %t", tc.name, got, tc.want)
		}
	}
}
