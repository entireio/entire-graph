package sem

import (
	"path"
	"strings"
	"unicode"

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
//   - A name typed in exact case: `parser` is the function parser, not the
//     class Parser beside it. Case still does not have to match for a
//     symbol to be found; it only decides between names that differ in case
//     alone.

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

// liftNamedSearchCandidates raises, without reordering them among
// themselves, the candidates the query names: first every region of a file
// the query names, then a symbol whose name the query typed in exact case
// over the candidates whose names differ from it in case alone. A lifted
// candidate scores just above the best candidate it must pass. The caller
// sorts afterwards.
func liftNamedSearchCandidates(candidates []searchCandidate, q searchQuery) {
	if len(candidates) == 0 {
		return
	}
	if len(q.namedFiles) > 0 || len(q.namedModules) > 0 {
		best, bestNamed := 0.0, -1.0
		for index := range candidates {
			score := candidates[index].score
			if searchQueryNamesPath(q, strings.ToLower(candidates[index].result.FilePath)) {
				bestNamed = max(bestNamed, score)
			} else {
				best = max(best, score)
			}
		}
		if bestNamed >= 0 && bestNamed <= best {
			raise := best - bestNamed + 1
			for index := range candidates {
				if searchQueryNamesPath(q, strings.ToLower(candidates[index].result.FilePath)) {
					candidates[index].score += raise
				}
			}
		}
	}
	for _, typed := range q.typedTokens {
		liftExactCaseCandidates(candidates, typed)
	}
}

// liftExactCaseCandidates raises the candidates named exactly typed over
// those whose names equal typed in a different case.
func liftExactCaseCandidates(candidates []searchCandidate, typed string) {
	exact, variant := -1.0, -1.0
	for index := range candidates {
		name := candidates[index].result.SymbolName
		switch {
		case name == "" || !strings.EqualFold(name, typed):
			continue
		case name == typed || norm.NFC.String(name) == typed:
			exact = max(exact, candidates[index].score)
		default:
			variant = max(variant, candidates[index].score)
		}
	}
	if exact < 0 || variant < exact {
		return
	}
	raise := variant - exact + 1
	for index := range candidates {
		if name := candidates[index].result.SymbolName; name == typed || norm.NFC.String(name) == typed {
			candidates[index].score += raise
		}
	}
}
