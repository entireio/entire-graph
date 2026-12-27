package sem

import (
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"
)

// CALLS alone identifies a caller, not a test. A Go test must be a
// package function with the Test prefix followed by a non-lowercase
// character. In particular, a helper ending in "Contest" is not a test.
func searchDirectTestCaller(r SearchResult) bool {
	if !IsConventionalTestPath(r.FilePath) {
		return false
	}
	if strings.HasSuffix(r.FilePath, ".go") {
		suffix, ok := strings.CutPrefix(r.SymbolName, "Test")
		first, _ := utf8.DecodeRuneInString(suffix)
		return ok && strings.HasSuffix(r.FilePath, "_test.go") && r.Kind == "function" &&
			r.SymbolName != "TestMain" && !unicode.IsLower(first)
	}
	if !searchTestNameShaped(r.SymbolName) {
		return false
	}
	// Require an identifier boundary for the marker in other test files
	// too. Preserve both test_foam and foamTest, but not foam_contest.
	for _, token := range searchTokenVariants(r.SymbolName) {
		switch token {
		case "test", "it", "spec", "should":
			return true
		}
	}
	return false
}

// A covering test describes a function through its own name, never through
// its body, enclosing suite or file name. Multiple edges (including CALLS
// and TESTS for the same pair) give each word one vote per target.
func searchTestNameTerms(candidates []searchCandidate, q searchQuery, relations []RelationRecord, index *searchSymbolIndex) map[string]map[string]bool {
	if q.declarationLookup || searchQuerySupplied(q, searchTestIntentWords...) {
		return nil
	}
	sources := make(map[string]bool)
	for i := range candidates {
		r := &candidates[i].result
		// Separate words can earn exact-symbol for a compacted test name.
		// Only a direct declaration lookup above excludes that evidence.
		if r.SymbolID != "" && searchEnclosableSymbolKind(r.Kind) && searchResultHasSignal(*r, "symbol-name") {
			sources[r.SymbolID] = searchDirectTestCaller(*r)
		}
	}
	if len(sources) == 0 {
		return nil
	}
	if index.lazy != nil {
		relations = index.lazy.testNameRelations(sources)
	}
	// A file-level TESTS marker describes the caller, even when its
	// resolved calls carry no scope evidence. Apply it before walking
	// the calls so their order cannot turn a helper into a test.
	for id, isTest := range TestScopedSymbolIDs(relations) {
		if !isTest {
			delete(sources, id)
		}
	}
	names := make(map[string]map[string]int)
	terms := make(map[string]map[string]bool)
	for i := range relations {
		r := &relations[i]
		direct, selected := sources[r.FromID]
		if !selected || r.TargetKind != "symbol" || r.FromID == r.ToID {
			continue
		}
		// TESTS is inferred even for an uncertain endpoint. Require a
		// concrete resolution independently of the relation's provenance.
		switch knownResolutions[r.Resolution] {
		case ProvenanceExtracted, ProvenanceInferred:
		default:
			continue
		}
		switch r.Type {
		case "TESTS":
			// The file marker was excluded by TargetKind above. A resolved
			// symbol edge can carry that same test scope plus its call site.
			if IsTestSupportRelation(*r) {
				continue
			}
		case "CALLS", "ASYNC_CALLS":
			if !direct {
				continue
			}
		default:
			continue
		}
		words, seen := names[r.FromID]
		if !seen {
			source, ok := index.lookup(r.FromID)
			if !ok {
				continue
			}
			words, _ = searchTermCounts(source.Name, q)
			names[source.ID] = words
		}
		if len(words) == 0 {
			continue
		}
		target, ok := index.lookup(r.ToID)
		if !ok || !searchEnclosableSymbolKind(target.Kind) || IsConventionalTestPath(target.FilePath) || q.namesDeclaration(&target) {
			continue
		}
		if terms[target.ID] == nil {
			terms[target.ID] = make(map[string]bool)
		}
		for term := range words {
			terms[target.ID][term] = true
		}
	}
	return terms
}

func (c *searchCandidate) addTestNameTerms(terms map[string]bool) {
	for term := range terms {
		c.termCounts[term]++
		c.docLength++
	}
	c.result.Signals = appendUnique(c.result.Signals, "test-name")
}

func addSearchTestNames(candidates []searchCandidate, q searchQuery, relations []RelationRecord, index *searchSymbolIndex, read contentReader, languages map[string]string, options SearchOptions) []searchCandidate {
	terms := searchTestNameTerms(candidates, q, relations, index)
	if len(terms) == 0 {
		return candidates
	}
	for i := range candidates {
		id := candidates[i].result.SymbolID
		if words := terms[id]; len(words) > 0 {
			candidates[i].addTestNameTerms(words)
			delete(terms, id)
		}
	}
	// A test can be the only lexical hit. Materialize its target using
	// the same scoped graph, source reader and display limits as a direct
	// match. Keep the pre-scoring order independent of map iteration.
	ids := make([]string, 0, len(terms))
	for id := range terms {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	for _, id := range ids {
		symbol, ok := index.lookup(id)
		if !ok {
			continue
		}
		language, inScope := languages[symbol.FilePath]
		if !inScope {
			continue
		}
		text, ok := read(symbol.FilePath)
		if !ok {
			continue
		}
		lines := strings.Split(text, "\n")
		start, end := clampRegion(symbol.StartLine, symbol.EndLine, len(lines))
		if start == 0 {
			continue
		}
		start = searchFunctionStart(lines, start, language)
		if c, ok := makeSearchDocument(q, symbol.FilePath, language, lines, start, end, symbol, options, terms[id]); ok {
			candidates = append(candidates, c)
		}
	}
	return candidates
}
