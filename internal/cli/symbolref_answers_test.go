package cli

import (
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// answerFixtureSymbols is the measured shape of both failures in one inventory: a name declared twice
// (lombok-3486) and a name the caller will spell differently (phpspreadsheet-3570).
func answerFixtureSymbols() []sem.SymbolRecord {
	return []sem.SymbolRecord{
		{ID: "ecl", Kind: "method", Name: "generateBuilderAbstractClass",
			QualifiedName: "HandleSuperBuilder.generateBuilderAbstractClass",
			FilePath:      "src/core/lombok/eclipse/handlers/HandleSuperBuilder.java", StartLine: 476, EndLine: 504},
		{ID: "jav", Kind: "method", Name: "generateBuilderAbstractClass",
			QualifiedName: "HandleSuperBuilder.generateBuilderAbstractClass",
			FilePath:      "src/core/lombok/javac/handlers/HandleSuperBuilder.java", StartLine: 454, EndLine: 480},
		{ID: "flat", Kind: "method", Name: "flattenSingleValue",
			QualifiedName: "Functions.flattenSingleValue",
			FilePath:      "src/PhpSpreadsheet/Calculation/Functions.php", StartLine: 619, EndLine: 626},
		{ID: "single", Kind: "class", Name: "Single", QualifiedName: "Single",
			FilePath: "src/PhpSpreadsheet/Calculation/Financial/CashFlow/Single.php", StartLine: 9, EndLine: 48},
		{ID: "deletion", Kind: "function", Name: "deletion", QualifiedName: "deletion",
			FilePath: "pkg/edit.go", StartLine: 3, EndLine: 9},
	}
}

// TestResolveFocusSymbolsOrFuzzyNeverAnswersEmpty is FIX B. Each case is a spelling an agent actually
// used, and the ladder has to reach the right symbol without inventing matches for a short fragment.
func TestResolveFocusSymbolsOrFuzzyNeverAnswersEmpty(t *testing.T) {
	t.Parallel()
	symbols := answerFixtureSymbols()
	for _, testCase := range []struct {
		name      string
		query     string
		wantFirst string
		wantFuzzy bool
		wantTier  symbolMatchTier
		wantNone  bool
	}{
		{name: "an exact match is not fuzzy", query: "flattenSingleValue",
			wantFirst: "flat", wantFuzzy: false, wantTier: symbolMatchExact},
		{name: "case only keeps the candidate and labels it", query: "flattensinglevalue",
			wantFirst: "flat", wantFuzzy: true, wantTier: symbolMatchCaseInsensitive},
		{name: "snake_case for a camelCase name — the measured phpspreadsheet miss",
			query: "flatten_single_value", wantFirst: "flat", wantFuzzy: true,
			wantTier: symbolMatchSeparatorInsensitive},
		{name: "the qualifier the caller did not know about",
			query: "Functions::flattenSingleValue", wantFirst: "flat", wantFuzzy: true,
			wantTier: symbolMatchSeparatorInsensitive},
		{name: "a dropped qualifier still reaches the member",
			query: "handleSuperBuilder.generate_builder_abstract_class", wantFirst: "ecl",
			wantFuzzy: true, wantTier: symbolMatchSeparatorInsensitive},
		{
			// The standing def invariant: a short fragment must never resolve to a longer name.
			name: "a four-letter fragment matches nothing", query: "dele", wantNone: true,
		},
		{name: "a name nothing shares a token with matches nothing",
			query: "zzzznotpresent", wantNone: true},
	} {
		t.Run(testCase.name, func(t *testing.T) {
			t.Parallel()
			ref := parseSymbolRef(testCase.query, "", 0, "", "", nil)
			matches, tier, fuzzy := resolveFocusSymbolsOrFuzzy(symbols, ref, symbolFuzzyCandidateLimit)
			if testCase.wantNone {
				if len(matches) != 0 {
					t.Fatalf("query %q matched %d symbols, want none (first %s)",
						testCase.query, len(matches), matches[0].ID)
				}
				return
			}
			if len(matches) == 0 {
				t.Fatalf("query %q returned nothing — FIX B must never answer empty", testCase.query)
			}
			if matches[0].ID != testCase.wantFirst {
				t.Fatalf("first match = %s, want %s (order is the answer for a fuzzy result)",
					matches[0].ID, testCase.wantFirst)
			}
			if fuzzy != testCase.wantFuzzy || tier != testCase.wantTier {
				t.Fatalf("fuzzy=%v tier=%s, want %v/%s", fuzzy, tier.label(),
					testCase.wantFuzzy, testCase.wantTier.label())
			}
			if len(matches) > symbolFuzzyCandidateLimit {
				t.Fatalf("returned %d candidates, over the limit of %d",
					len(matches), symbolFuzzyCandidateLimit)
			}
		})
	}
}

// TestFuzzyResolutionHonoursTheCallersNarrowing pins that --file/--kind still apply: a fuzzy NAME plus
// an exact file is a much better answer than a fuzzy name alone.
func TestFuzzyResolutionHonoursTheCallersNarrowing(t *testing.T) {
	t.Parallel()
	symbols := answerFixtureSymbols()
	ref := parseSymbolRef("generate_builder_abstract_class",
		"src/core/lombok/javac/handlers/HandleSuperBuilder.java", 0, "", "", nil)
	matches, _, fuzzy := resolveFocusSymbolsOrFuzzy(symbols, ref, symbolFuzzyCandidateLimit)
	if !fuzzy || len(matches) != 1 || matches[0].ID != "jav" {
		t.Fatalf("fuzzy=%v matches=%d, want exactly the javac definition", fuzzy, len(matches))
	}
	kinded := parseSymbolRef("flatten_single_value", "", 0, "class", "", nil)
	if matches, _, _ := resolveFocusSymbolsOrFuzzy(symbols, kinded, symbolFuzzyCandidateLimit); len(matches) > 0 &&
		matches[0].Kind != "class" {
		t.Fatalf("--kind class was ignored: got %s", matches[0].Kind)
	}
}

// TestSymbolIdentifierTokensSplitsEverySpelling pins the tokenizer the ladder is built on.
func TestSymbolIdentifierTokensSplitsEverySpelling(t *testing.T) {
	t.Parallel()
	want := map[string]bool{"flatten": true, "single": true, "value": true}
	for _, spelling := range []string{
		"flattenSingleValue", "flatten_single_value", "FLATTEN_SINGLE_VALUE",
		"flatten-single-value", "Flatten::Single::Value", "flatten.single.value",
	} {
		got := symbolIdentifierTokens(spelling)
		if len(got) != len(want) {
			t.Fatalf("%q -> %v, want %v", spelling, got, want)
		}
		for token := range want {
			if !got[token] {
				t.Fatalf("%q -> %v, missing %q", spelling, got, token)
			}
		}
	}
	// A capital run ends a word at its last capital: HTTPServer is http + server, not h+t+t+p+server.
	if got := symbolIdentifierTokens("HTTPServer"); !got["http"] || !got["server"] || len(got) != 2 {
		t.Fatalf("HTTPServer -> %v, want {http, server}", got)
	}
}

// TestWriteDisambiguationListingAnswersInsteadOfRefusing is FIX A at the renderer: every definition,
// every selector, source for the top ones, and NO instruction to re-run.
func TestWriteDisambiguationListingAnswersInsteadOfRefusing(t *testing.T) {
	t.Parallel()
	definitions := []neighborEndpoint{
		{Name: "generateBuilderAbstractClass", QualifiedName: "HandleSuperBuilder.generateBuilderAbstractClass",
			Kind: "method", FilePath: "eclipse/HandleSuperBuilder.java", StartLine: 476},
		{Name: "generateBuilderAbstractClass", QualifiedName: "HandleSuperBuilder.generateBuilderAbstractClass",
			Kind: "method", FilePath: "javac/HandleSuperBuilder.java", StartLine: 454},
	}
	bodies := []symbolMatchBody{
		{Name: "HandleSuperBuilder.generateBuilderAbstractClass", Kind: "method",
			FilePath: "eclipse/HandleSuperBuilder.java", StartLine: 476, EndLine: 478,
			Source: "private EclipseNode generateBuilderAbstractClass() {\n\treturn null;\n}"},
	}
	var out strings.Builder
	writeDisambiguationListing(&out, "HandleSuperBuilder.generateBuilderAbstractClass", 2, definitions, bodies)
	rendered := out.String()
	// The refusal is gone. This is the measured +$2.22 instruction.
	for _, forbidden := range []string{"rerun", "Ambiguous symbol"} {
		if strings.Contains(rendered, forbidden) {
			t.Fatalf("listing still refuses (%q):\n%s", forbidden, rendered)
		}
	}
	for _, want := range []string{
		"matches 2 definitions", "eclipse/HandleSuperBuilder.java:476", "javac/HandleSuperBuilder.java:454",
		"--symbol HandleSuperBuilder.generateBuilderAbstractClass --file eclipse/HandleSuperBuilder.java --line 476",
		"private EclipseNode generateBuilderAbstractClass() {",
	} {
		if !strings.Contains(rendered, want) {
			t.Fatalf("listing is missing %q:\n%s", want, rendered)
		}
	}
}

// TestWriteFuzzyMatchListingSaysHowItMatched pins FIX B's labelling. Silently returning a different
// symbol than the one asked for would be worse than the empty answer it replaced.
func TestWriteFuzzyMatchListingSaysHowItMatched(t *testing.T) {
	t.Parallel()
	var out strings.Builder
	writeFuzzyMatchListing(&out, "flatten_single_value", symbolMatchSeparatorInsensitive,
		[]neighborEndpoint{{Name: "flattenSingleValue", QualifiedName: "Functions.flattenSingleValue",
			Kind: "method", FilePath: "Functions.php", StartLine: 619}},
		[]symbolMatchBody{{Name: "Functions.flattenSingleValue", FilePath: "Functions.php",
			StartLine: 619, EndLine: 620, Source: "public static function flattenSingleValue($value = '')\n{"}})
	rendered := out.String()
	for _, want := range []string{
		`No exact match for "flatten_single_value"`, "separator-insensitive match",
		"Functions.php:619", "public static function flattenSingleValue",
	} {
		if !strings.Contains(rendered, want) {
			t.Fatalf("fuzzy listing is missing %q:\n%s", want, rendered)
		}
	}
	// Round-trip the label so a response carrying it renders the same rung it was resolved at.
	if got := symbolMatchTierFromLabel(symbolMatchSeparatorInsensitive.label()); got != symbolMatchSeparatorInsensitive {
		t.Fatalf("label round-trip gave %s", got.label())
	}
	if fuzzyKindLabel(false, symbolMatchSubstring) != "" {
		t.Fatal("an exact match reported a fuzzy rung")
	}
}

func TestCaseFoldedLookupDisclosure(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"store.py": "class Store:\n    def record(self): pass\n",
	})
	for _, verb := range []string{"def", "neighbors", "impact"} {
		t.Run(verb, func(t *testing.T) {
			for _, name := range []string{"Store.Record", "store.record"} {
				out := runAnswerCLIWithExit(t, repo, ExitNoMatch, verb, "--symbol", name, "--format", "text")
				if !strings.Contains(out, `No exact match for "`+name+`"`) || !strings.Contains(out, "case-insensitive") ||
					!strings.Contains(out, "store.py:2") || strings.Contains(out, "Closest 0") {
					t.Errorf("%s %s: missing or incorrect disclosure:\n%s", verb, name, out)
				}
			}
			out := runAnswerCLIWithExit(t, repo, ExitNoMatch, verb, "--head", "--symbol", "store.record", "--format", "json")
			var response struct {
				Kind string `json:"fuzzy_match_kind"`
			}
			decodeAnswer(t, out, &response)
			if response.Kind != "case-insensitive" {
				t.Errorf("match kind = %q", response.Kind)
			}
			exact := runAnswerCLI(t, repo, verb, "--symbol", "Store.record", "--format", "text")
			if strings.Contains(exact, "No exact match") || (!strings.Contains(exact, "store.py:2") && !strings.Contains(exact, "Store.record")) {
				t.Errorf("unexpected exact result:\n%s", exact)
			}
		})
	}
}

func TestPythonNestedClassCaseCollision(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := newRiskScopeRepo(t, map[string]string{
		"store.py": "class Store:\n    def record(self): pass\n    class Record:\n        def m(self): pass\n",
	})
	for _, verb := range []string{"def", "neighbors", "impact"} {
		exact := runAnswerCLI(t, repo, verb, "--symbol", "Store.Record", "--format", "text")
		// An impact result with no dependents shows the qualified name alone.
		if strings.Contains(exact, "No exact match") || (!strings.Contains(exact, "store.py:3") &&
			!(verb == "impact" && strings.Contains(exact, "Store.Record"))) {
			t.Errorf("%s missed the nested class:\n%s", verb, exact)
		}
		folded := runAnswerCLIWithExit(t, repo, ExitNoMatch, verb, "--symbol", "store.record", "--format", "text")
		if !strings.Contains(folded, "case-insensitive") || !strings.Contains(folded, "store.py:2") {
			t.Errorf("%s missed the method or the spelling notice:\n%s", verb, folded)
		}
	}
}

func TestQualifiedCaseCollision(t *testing.T) {
	snapshot := sem.ProviderSnapshot{Symbols: []sem.SymbolRecord{
		{ID: "method", Kind: "method", Name: "record", QualifiedName: "Store.record"},
		{ID: "class", Kind: "class", Name: "Record", QualifiedName: "Store.Record"},
	}}
	for _, tc := range []struct {
		query, kind, label string
	}{
		{"Store.Record", "class", ""},
		{"Record", "class", ""},
		{"Store.record", "method", ""},
		{"store.record", "method", "case-insensitive"},
		{"store.Record", "class", "case-insensitive"},
	} {
		got := buildDefResponse(snapshot, defFlags{Symbol: tc.query})
		if len(got.Declarations) != 1 || got.Declarations[0].Kind != tc.kind || got.FuzzyMatchKind != tc.label {
			t.Errorf("def %q: %+v", tc.query, got)
		}
		matches, tier, fuzzy := resolveFocusSymbolsOrFuzzy(snapshot.Symbols, symbolRef{Name: tc.query}, symbolFuzzyCandidateLimit)
		if len(matches) != 1 || matches[0].Kind != tc.kind || fuzzyKindLabel(fuzzy, tier) != tc.label {
			t.Errorf("%q: %v, %s", tc.query, matches, tier.label())
		}
	}
}

func TestCompactNeighborsKeepsCaseNotice(t *testing.T) {
	response := neighborResponse{
		Query: "Store.Record", FuzzyMatch: true, FuzzyMatchKind: "case-insensitive",
		Matches: []neighborFocus{{Symbol: neighborEndpoint{Name: "record", FilePath: "store.py", StartLine: 2}}},
	}
	out := string(compactAgentNeighbors(response, 140))
	if !strings.Contains(out, "case-insensitive") || !strings.Contains(out, "store.py:2") {
		t.Fatalf("compact answer lost match or notice: %q", out)
	}
}

func TestDefExactCanonicalFormBeatsFoldedLiteral(t *testing.T) {
	snapshot := sem.ProviderSnapshot{Symbols: []sem.SymbolRecord{
		{ID: "literal", Name: "Store::record", QualifiedName: "Store::record", Kind: "method"},
		{ID: "canonical", Name: "Record", QualifiedName: "Store.Record", Kind: "class"},
	}}
	got := buildDefResponse(snapshot, defFlags{Symbol: "Store::Record"})
	if got.FuzzyMatchKind != "" || len(got.Declarations) != 1 || got.Declarations[0].Kind != "class" {
		t.Fatalf("expected exact canonical spelling: %+v", got)
	}
}

func TestFoldedLookupKeepsCallersWithinBudget(t *testing.T) {
	// The body alone exceeds impact's default budget. A match notice must
	// still leave room for the relationships the caller asked for.
	repo := newRiskScopeRepo(t, map[string]string{
		"store.go": "package store\nfunc Record() {\n" +
			strings.Repeat("// body padding for the source listing\n", 120) +
			"}\nfunc Save() { Record() }\n",
	})
	for _, verb := range []string{"impact", "neighbors"} {
		t.Run(verb, func(t *testing.T) {
			out := runAnswerCLIWithExit(t, repo, ExitNoMatch, verb, "--symbol", "record", "--format", "text")
			if !strings.Contains(out, "case-insensitive") || !strings.Contains(out, "Save") ||
				strings.Contains(out, "body padding") {
				t.Fatalf("expected case notice and caller without the matched body:\n%s", out)
			}
		})
	}
}

func TestCaseAndAccentFolding(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"tax.py": "def impôt(): pass\n"})
	for _, verb := range []string{"def", "neighbors", "impact"} {
		t.Run(verb, func(t *testing.T) {
			out := runAnswerCLIWithExit(t, repo, ExitNoMatch, verb, "--head", "--symbol", "IMPOT", "--format", "text")
			if !strings.Contains(out, "case-insensitive") || !strings.Contains(out, "impôt") {
				t.Errorf("missing case notice or match:\n%s", out)
			}
			out = runAnswerCLI(t, repo, verb, "--symbol", "impot", "--format", "text")
			if strings.Contains(out, "No exact match") || !strings.Contains(out, "impôt") {
				t.Errorf("unexpected accent-only result:\n%s", out)
			}
		})
	}
}

func TestAccentOnlyBeatsMixedCaseAndAccent(t *testing.T) {
	symbols := []sem.SymbolRecord{
		{Name: "Impôt", QualifiedName: "Tax.Impôt"},
		{Name: "impôt", QualifiedName: "Tax.impôt"},
	}
	for _, query := range []string{"impot", "Tax.impot"} {
		matches, rank := resolveFocusSpelling(symbols, symbolRef{Name: query})
		if rank != spellingAccentFolded || len(matches) != 1 || matches[0].Name != "impôt" {
			t.Errorf("%q: got %v (rank %d)", query, matches, rank)
		}
	}
}

func TestDefLiteralCaseBeatsCanonicalAccent(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"literal.md": "# Store::record\n",
		"dotted.md":  "# Store.Récord\n",
	})
	for _, view := range [][]string{nil, {"--head"}} {
		args := append([]string{"def", "--symbol", "Store::Record", "--format", "text"}, view...)
		out := runAnswerCLIWithExit(t, repo, ExitNoMatch, args...)
		if !strings.Contains(out, "literal.md:1") || !strings.Contains(out, "case-insensitive") ||
			strings.Contains(out, "dotted.md:1") {
			t.Errorf("expected literal case match for %v:\n%s", args, out)
		}
	}
}
