package sem

import (
	"slices"
	"strings"
)

// Compile the same word equivalence used for names once per query. The
// scorer looks up whole source tokens. File and line selection only need
// additional probes when the query isn't already a substring of the form.
// Neither table adds terms to the query or changes the identifier bonus.
type searchInflections struct {
	words  map[string][]string // source spelling -> written terms
	probes map[string][]string // written term -> extra substrings to find
}

func searchTextInflections(terms []string, weights map[string]float64) searchInflections {
	forms := searchInflections{words: map[string][]string{}, probes: map[string][]string{}}
	for _, term := range terms {
		if weights[term] < 1 || len(term) < 3 || searchStopWords[term] {
			continue
		}
		add := func(word string) {
			if word != term && searchNameTokenMatchesTerm([]string{word}, term) {
				forms.words[word] = appendUnique(forms.words[word], term)
			}
		}
		for _, root := range searchNameWordVariants(term) {
			// Invert the suffix rules, checking the same length and
			// spelling guards as a name match before admitting a word.
			add(root)
			add(root + "s")
			add(root + "es")
			if root != term {
				forms.probes[term] = appendUnique(forms.probes[term], root)
			}
			if strings.HasSuffix(root, "y") {
				plural := strings.TrimSuffix(root, "y") + "ies"
				add(plural)
				if plural != term {
					forms.probes[term] = appendUnique(forms.probes[term], plural)
				}
			}
		}
	}
	return forms
}

func (forms searchInflections) patterns(terms []string) []string {
	if len(forms.probes) == 0 {
		return terms
	}
	out := slices.Clone(terms)
	for _, term := range terms {
		out = appendUnique(out, forms.probes[term]...)
	}
	return out
}

func (forms searchInflections) matches(lower, term string) bool {
	for _, spelling := range forms.probes[term] {
		if strings.Contains(lower, spelling) {
			return true
		}
	}
	return false
}

// Keep all matches available to retrieval and document frequency counting.
// Only scoring needs to know how many came from alternate spellings.
type searchInflectionHits map[string]int

// A stem inferred from a plural may already be a spelling of that same
// word. Keep it for retrieval, but don't ask a passage to cover it twice.
func (q *searchQuery) redundantStem(term string) bool {
	return q.weights[term] < 1 && !q.inferredAbbreviations[term] && len(q.inflections.words[term]) > 0
}

func (h *searchInflectionHits) add(counts map[string]int, term string) {
	counts[term]++
	if h != nil {
		h.record(term, 1)
	}
}

func (h *searchInflectionHits) record(term string, n int) {
	if *h == nil {
		*h = make(searchInflectionHits)
	}
	(*h)[term] += n
}

// An inflection can stand in for a missing word once, at the same weight
// as an inferred stem. When the spelling is present, use its actual frequency.
func searchTermCredit(n, alternate int) (int, float64) {
	if n == 0 {
		return 0, 0
	}
	if literal := n - alternate; literal > 0 {
		return literal, 1
	}
	return 1, searchMorphologyWeight
}
