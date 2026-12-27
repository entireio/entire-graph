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
	matcher := newSearchMatcherWithForms(q.terms, q.inflections)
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
	return newSearchMatcherWithForms(terms, searchInflections{})
}

func newSearchMatcherWithForms(terms []string, forms searchInflections) searchTermMatcher {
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
		for _, spelling := range forms.probes[term] {
			add(index, spelling)
		}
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
	found := make([]bool, matcher.termCount)
	scanText := text
	var views []string
	if !asciiString(text) {
		scanText = strings.ToLower(text)
		// Decomposed text matches a term in composed form, and an
		// accent-free term (`impot`) names accented text (`impôt`).
		views = searchTextViews(scanText)
	}
	remaining := matcher.scan(scanText, found, matcher.termCount)
	for _, view := range views {
		remaining = matcher.scan(view, found, remaining)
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
// returns how many terms are still unfound.
func (matcher searchTermMatcher) scan(scanText string, found []bool, remaining int) int {
	state := 0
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
				found[index] = true
				remaining--
			}
		}
	}
	return remaining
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
