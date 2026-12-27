package sem

import (
	"path"
	"strings"
	"unicode"
	"unicode/utf8"

	"golang.org/x/text/unicode/norm"
)

// Names the caller typed exactly
// ==============================
//
// Two signals in a query are stronger than any term overlap, and the ranking
// honours them after scoring (liftNamedSearchCandidates):
//
//   - A file the query names: "what does billing.py do" asks about
//     billing.py, and `pkg.util.strings` is the module pkg/util/strings.py.
//     Its regions rank first, ahead of a file that merely mentions billing.
//   - A name typed in exact case, as the whole query or in identifier
//     shape: `parser` is the function parser, not the class Parser beside
//     it. Case still does not have to match for a symbol to be found; it
//     only decides between names that differ in case alone.

// searchNamedPathScore is the path score of a file the query names. It is the
// score of four whole-term base-name matches, enough to select the file
// before its content is read (committedSearchFiles admits it by path).
const searchNamedPathScore = 10.0

// searchModuleEntryStems are the file stems that stand for their directory
// as a module: Python's package __init__, JavaScript's index and Rust's mod.
var searchModuleEntryStems = []string{"__init__", "index", "mod"}

// searchQueryNamedPaths returns the files the query's words name by path,
// and the module paths they name by dotted path, lowercased. A word names a
// file when its extension is one a language claims (`billing.py`,
// `app/billing.py`); it names a module when it is two or more identifiers
// joined by dots and names no file (`pkg.util.strings`), unless it is
// written as a call (`SegmentInfos.replace()`, one of dottedCalls): that
// names a member, not a module.
func searchQueryNamedPaths(tokens, dottedCalls []string) (files, modules []string) {
tokens:
	for _, token := range tokens {
		token = strings.ToLower(strings.Trim(token, ".:/-"))
		token = strings.TrimPrefix(token, "./")
		if token == "" || !strings.Contains(token, ".") {
			continue
		}
		if _, known := languageForPath(token); known && path.Ext(token) != "" {
			files = appendUnique(files, token)
			continue
		}
		for _, call := range dottedCalls {
			if token == call || strings.HasSuffix(token, "."+call) {
				continue tokens
			}
		}
		if module, ok := DottedModulePath(token); ok {
			modules = appendUnique(modules, module)
		}
	}
	return files, modules
}

// DottedModulePath turns `pkg.util.strings` into `pkg/util/strings` when
// every dot-separated segment is an identifier.
func DottedModulePath(token string) (string, bool) {
	segments := strings.Split(token, ".")
	if len(segments) < 2 {
		return "", false
	}
	for _, segment := range segments {
		if segment == "" {
			return "", false
		}
		for index, r := range segment {
			if !(r == '_' || unicode.IsLetter(r) || index > 0 && unicode.IsDigit(r)) {
				return "", false
			}
		}
	}
	return strings.Join(segments, "/"), true
}

// searchQueryNamesPath reports whether the query names the file at lower, a
// lowercased slash-separated path: the path is a named file or ends in one
// at a directory boundary, or its stem is a named module path, or the entry
// file of one.
func searchQueryNamesPath(q searchQuery, lower string) bool {
	return searchReadingNamesPath(q.searchNamedReading, lower)
}

// searchReadingNamesPath is searchQueryNamesPath for a reading.
func searchReadingNamesPath(q searchNamedReading, lower string) bool {
	for _, file := range q.namedFiles {
		if lower == file || strings.HasSuffix(lower, "/"+file) {
			return true
		}
	}
	if len(q.namedModules) == 0 {
		return false
	}
	for _, module := range q.namedModules {
		if ModulePathNamesFile(module, lower) {
			return true
		}
	}
	return false
}

// ModulePathNamesFile reports whether module, a slash-separated module path
// such as DottedModulePath returns, names the file at filePath: the file's
// path without its extension is the module path or ends in it at a directory
// boundary, or the file is the module's entry file (`__init__`, `index`,
// `mod`). Both are compared lowercased.
func ModulePathNamesFile(module, filePath string) bool {
	module = strings.ToLower(module)
	lower := strings.ToLower(filePath)
	stem := strings.TrimSuffix(lower, path.Ext(lower))
	if stem == module || strings.HasSuffix(stem, "/"+module) {
		return true
	}
	for _, entry := range searchModuleEntryStems {
		if within := module + "/" + entry; stem == within || strings.HasSuffix(stem, "/"+within) {
			return true
		}
	}
	return false
}

// searchNamedReading is what a query names outright, read once by
// readSearchQuery and honoured by liftNamedRanking for both query and
// context.
type searchNamedReading struct {
	// typedTokens are the query's words as the caller spelled them, case
	// kept; namedFiles and namedModules the files the query names by path
	// (`billing.py`) or by dotted module path (`pkg.util.strings`, kept as
	// `pkg/util/strings`), lowercased.
	typedTokens  []string
	namedFiles   []string
	namedModules []string
}

// searchQueryReading is the reading of a query that query and context
// share: its words in any script, in Normalization Form C, with what it names.
type searchQueryReading struct {
	searchNamedReading
	text string // the query in Normalization Form C, URL state stripped
}

// readSearchQuery reads a query's words (searchQueryWordPattern) and the
// files and names it names.
func readSearchQuery(query string) searchQueryReading {
	text := norm.NFC.String(stripSearchQueryURLState(query))
	tokens := searchQueryWordPattern.FindAllString(text, -1)
	files, modules := searchQueryNamedPaths(tokens, dottedCallMentionsIn(text))
	return searchQueryReading{
		searchNamedReading: searchNamedReading{typedTokens: tokens, namedFiles: files, namedModules: modules},
		text:               text,
	}
}

// searchMemberKinds are the kinds liftNamedRanking does not lift by case.
var searchMemberKinds = map[string]bool{"field": true, "property": true, "variable": true, "parameter": true}

// searchOneLetterTerms is the fallback for a query with no longer term: its
// one-letter words, lowercased, which name one-letter symbols (`f`, `x`).
func searchOneLetterTerms(tokens []string) []string {
	var terms []string
	for _, raw := range tokens {
		term := strings.ToLower(raw)
		if r, size := utf8.DecodeRuneInString(term); size == len(term) && (unicode.IsLetter(r) || unicode.IsDigit(r)) {
			terms = appendUnique(terms, term)
		}
	}
	return terms
}

// liftNamedSearchCandidates applies liftNamedRanking to query's candidates.
func liftNamedSearchCandidates(candidates []searchCandidate, q searchQuery) {
	liftNamedRanking(len(candidates), func(index int) (string, string, string, *float64) {
		result := &candidates[index].result
		return result.SymbolName, result.Kind, result.FilePath, &candidates[index].score
	}, q.searchNamedReading)
}

// liftNamedRanking raises, without reordering them among themselves, the
// ranked entries the query names: an entry whose name the query typed in
// exact case over the entries whose names differ from it in case alone, and
// then, above everything else, every entry in a file the query names. A name counts as typed
// only as the whole query or a word in identifier shape: a prose word
// ("capabilities json languages") says nothing about case. A lifted entry
// scores just above the best entry it must pass. A member (a field, property
// or variable) is not lifted by case: it is shown inside its container, so
// the spelling of its own name says nothing about the region the caller sees.
// entry returns the name, kind, file path and score of the entry at index;
// the caller sorts afterwards.
func liftNamedRanking(count int, entry func(int) (name, kind, filePath string, score *float64), reading searchNamedReading) {
	if count == 0 {
		return
	}
	for _, typed := range reading.typedTokens {
		if len(reading.typedTokens) != 1 && !identifierShapedToken(typed) {
			continue
		}
		exact, variant := -1.0, -1.0
		for index := range count {
			name, kind, _, score := entry(index)
			switch {
			case name == "" || !strings.EqualFold(name, typed):
			case searchMemberKinds[kind]:
			case name == typed || norm.NFC.String(name) == typed:
				exact = max(exact, *score)
			default:
				variant = max(variant, *score)
			}
		}
		if exact < 0 || variant < exact {
			continue
		}
		raise := variant - exact + 1
		for index := range count {
			if name, kind, _, score := entry(index); !searchMemberKinds[kind] && (name == typed || norm.NFC.String(name) == typed) {
				*score += raise
			}
		}
	}
	// Last, so no case lift can cross it.
	if len(reading.namedFiles) > 0 || len(reading.namedModules) > 0 {
		named := make([]bool, count)
		best, bestNamed := 0.0, -1.0
		for index := range count {
			_, _, filePath, score := entry(index)
			named[index] = searchReadingNamesPath(reading, strings.ToLower(filePath))
			if named[index] {
				bestNamed = max(bestNamed, *score)
			} else {
				best = max(best, *score)
			}
		}
		if bestNamed >= 0 && bestNamed <= best {
			raise := best - bestNamed + 1
			for index := range count {
				if _, _, _, score := entry(index); named[index] {
					*score += raise
				}
			}
		}
	}
}
