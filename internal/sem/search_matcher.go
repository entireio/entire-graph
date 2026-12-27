package sem

import "strings"

// searchTermMatcher is a compact ASCII case-insensitive Aho-Corasick matcher.
// Issue and source identifiers are overwhelmingly ASCII; uncommon non-ASCII
// terms use a separate Unicode-aware fallback.
type searchTermMatcher struct {
	nodes       []searchMatcherNode
	fallback    []searchFallbackTerm
	termCount   int
	aliasTerms  map[int]string
	aliasTokens map[string][]int
	stems       []int
	forms       []int
	checkWords  bool
	query       *searchQuery
}

type searchMatcherNode struct {
	next    map[byte]int
	failure int
	outputs []int
}

type searchFallbackTerm struct {
	index int
	term  string
}

// Query aliases carry stricter boundaries than the caller's explicit substrings.
func newSearchQueryTermMatcher(q searchQuery) searchTermMatcher {
	matcher := newSearchMatcherWithForms(q.terms, &q)
	matcher.aliasTerms = map[int]string{}
	matcher.aliasTokens = map[string][]int{}
	termIndexes := map[string]int{}
	for index, term := range q.terms {
		termIndexes[term] = index
		if q.inferredAbbreviations[term] {
			matcher.aliasTerms[index] = term
		}
	}
	for token, aliases := range q.aliasTokens {
		for _, alias := range aliases {
			matcher.aliasTokens[token] = append(matcher.aliasTokens[token], termIndexes[alias])
		}
	}
	return matcher
}

func newSearchTermMatcher(terms []string) searchTermMatcher {
	return newSearchMatcherWithForms(terms, nil)
}

func newSearchMatcherWithForms(terms []string, q *searchQuery) searchTermMatcher {
	matcher := searchTermMatcher{
		nodes:     []searchMatcherNode{{next: map[byte]int{}}},
		termCount: len(terms),
	}
	add := func(index int, term string) {
		if term == "" || !asciiString(term) {
			if term != "" {
				matcher.fallback = append(matcher.fallback, searchFallbackTerm{index: index, term: term})
			}
			return
		}
		state := 0
		for offset := 0; offset < len(term); offset++ {
			character := lowerASCII(term[offset])
			next, ok := matcher.nodes[state].next[character]
			if !ok {
				next = len(matcher.nodes)
				matcher.nodes[state].next[character] = next
				matcher.nodes = append(matcher.nodes, searchMatcherNode{next: map[byte]int{}})
			}
			state = next
		}
		matcher.nodes[state].outputs = append(matcher.nodes[state].outputs, index)
	}
	for index, term := range terms {
		add(index, term)
		if q == nil || q.declarationLookup || q.inferredAbbreviations[term] {
			continue
		}
		if q.weights[term] > 0 && q.weights[term] < 1 {
			matcher.stems = append(matcher.stems, index)
		}
		if len(q.inflections.probes[term]) > 0 {
			// A shared extra slot says a spelling might be present. Never
			// count that substring as a hit for the written term itself.
			matcher.forms = append(matcher.forms, index)
			for _, spelling := range q.inflections.probes[term] {
				add(len(terms), spelling)
			}
		}
	}
	// A substring can find a file, but must not add a missing word to
	// the denominator used for name coverage.
	matcher.checkWords = q != nil && !q.declarationLookup && len(q.words) > 0
	if matcher.checkWords || len(matcher.forms)+len(matcher.stems) > 0 {
		matcher.query = q
	}
	matcher.buildFailures()
	return matcher
}

func (matcher *searchTermMatcher) buildFailures() {
	queue := make([]int, 0, len(matcher.nodes))
	for _, state := range matcher.nodes[0].next {
		queue = append(queue, state)
	}
	for len(queue) > 0 {
		state := queue[0]
		queue = queue[1:]
		for character, next := range matcher.nodes[state].next {
			queue = append(queue, next)
			failure := matcher.nodes[state].failure
			for failure != 0 {
				if target, ok := matcher.nodes[failure].next[character]; ok {
					failure = target
					break
				}
				failure = matcher.nodes[failure].failure
			}
			if failure == 0 {
				if target, ok := matcher.nodes[0].next[character]; ok && target != next {
					failure = target
				}
			}
			matcher.nodes[next].failure = failure
			matcher.nodes[next].outputs = append(matcher.nodes[next].outputs, matcher.nodes[failure].outputs...)
		}
	}
}

func (matcher searchTermMatcher) match(text string) []bool {
	// Generic substring probes do not compute document frequencies.
	matcher.checkWords = false
	return matcher.matchFile("", text, true)
}

func (matcher searchTermMatcher) matchFile(path, text string, inflect bool) []bool {
	// Prose parents already handle word families. Preserve their substring
	// frequencies and alias boundaries. This copy still needs the automaton's
	// extra slot for the code spellings, but it ignores those hits.
	if matcher.query != nil && proseParentPath(path) {
		inflect = false
		matcher.stems = nil
	}
	// Paths retain their literal substring matching policy.
	matcher.checkWords = matcher.checkWords && inflect
	size := matcher.termCount
	if len(matcher.forms) > 0 {
		size++
	}
	found := make([]bool, size)
	scanText := text
	var views []string
	nonASCII := !asciiString(text)
	if nonASCII {
		scanText = strings.ToLower(text)
		// Decomposed text matches a term in composed form, and an
		// accent-free term (`impot`) names accented text (`impôt`).
		views = searchTextViews(scanText)
	}
	remaining, verify := matcher.scan(scanText, found, size)
	for _, view := range views {
		remaining, _ = matcher.scan(view, found, remaining)
	}
	if len(matcher.fallback) > 0 {
		lower := strings.ToLower(text)
		for _, fallback := range matcher.fallback {
			if found[fallback.index] {
				continue
			}
			found[fallback.index] = strings.Contains(lower, fallback.term)
			for _, view := range views {
				found[fallback.index] = found[fallback.index] || strings.Contains(view, fallback.term)
			}
		}
	}
	// Case folding and accent removal can change byte offsets. Use the
	// scorer's boundaries for these hits, too.
	if matcher.checkWords && nonASCII {
		for i, term := range matcher.query.terms {
			verify = verify || found[i] && matcher.query.words[term]
		}
	}
	if len(matcher.forms) > 0 {
		if inflect && found[matcher.termCount] {
			for _, i := range matcher.forms {
				verify = verify || !found[i]
			}
		}
		found = found[:matcher.termCount]
	}
	for _, i := range matcher.stems {
		verify = verify || found[i]
	}
	if verify {
		q := *matcher.query
		if !inflect {
			q.inflections = searchInflections{}
		}
		counts, _ := searchTermCounts(text, q)
		if inflect {
			for _, i := range matcher.forms {
				found[i] = found[i] || counts[q.terms[i]] > 0
			}
		}
		for _, i := range matcher.stems {
			found[i] = counts[q.terms[i]] > 0
		}
		if matcher.checkWords {
			for i, term := range q.terms {
				if q.words[term] {
					found[i] = counts[term] > 0
				}
			}
		}
		for i, term := range matcher.aliasTerms {
			found[i] = counts[term] > 0
		}
		return found
	}
	if len(matcher.aliasTerms) > 0 {
		for index := range matcher.aliasTerms {
			found[index] = false
		}
		for _, tokens := range searchSourceTokens(text) {
			for _, token := range tokens {
				for _, index := range matcher.aliasTokens[token] {
					found[index] = true
				}
			}
		}
	}
	return found
}

// scan runs the automaton over lowered text, marking the terms it finds, and
// returns the remaining count and whether a word needs token verification.
func (matcher searchTermMatcher) scan(scanText string, found []bool, remaining int) (int, bool) {
	state := 0
	verify := false
	for offset := 0; offset < len(scanText) && remaining > 0; offset++ {
		character := scanText[offset]
		if character >= 128 {
			state = 0
			continue
		}
		character = lowerASCII(character)
		for state != 0 {
			if _, ok := matcher.nodes[state].next[character]; ok {
				break
			}
			state = matcher.nodes[state].failure
		}
		if next, ok := matcher.nodes[state].next[character]; ok {
			state = next
		}
		for _, index := range matcher.nodes[state].outputs {
			if !found[index] {
				// A full ASCII segment is already a token. Inside an
				// identifier the same bytes may be a camel-case word or
				// just a substring, so defer to the scorer.
				if matcher.checkWords && !verify && index < matcher.termCount {
					term := matcher.query.terms[index]
					start := offset + 1 - len(term)
					verify = matcher.query.words[term] && (start > 0 && asciiSearchAlnum(scanText[start-1]) ||
						offset+1 < len(scanText) && asciiSearchAlnum(scanText[offset+1]))
				}
				found[index] = true
				remaining--
			}
		}
	}
	return remaining, verify
}

func asciiString(value string) bool {
	for offset := 0; offset < len(value); offset++ {
		if value[offset] >= 128 {
			return false
		}
	}
	return true
}

func lowerASCII(value byte) byte {
	if value >= 'A' && value <= 'Z' {
		return value + ('a' - 'A')
	}
	return value
}
