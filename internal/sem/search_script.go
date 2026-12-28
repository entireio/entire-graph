package sem

import (
	"context"
	"regexp"
	"slices"
	"strings"
	"sync"
	"unicode"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/gitutil"
	"golang.org/x/text/unicode/norm"
)

// Queries in any script
// =====================
//
// A query is read as words of letters, marks and digits in any script, the
// way a Unicode-aware identifier is written. Two script families need more
// than that:
//
//   - Latin letters carry accents that a caller often does not type: `impot`
//     names `impôt`. FoldLatinAccents removes the combining marks that sit on
//     a Latin letter, so both spellings meet. Marks on letters of other
//     scripts are kept: the dakuten turns か into が, a different word, and
//     Cyrillic й is not и.
//   - Han, Hiragana, Katakana and Hangul are written without spaces between
//     words, so a run of them is one regexp word however many words it holds.
//     searchUnspacedSegments splits such a run into overlapping two-letter
//     segments (the bigram segmentation full-text engines use for these
//     scripts when no dictionary is available), beside the run itself, so a
//     sentence that contains a function's name finds it, and the exact name
//     is still a term of its own.
//
// Both steps are pure functions of the text and the Unicode tables Go ships,
// so the same query always yields the same terms.

// FoldLatinAccents returns s with every combining mark that follows a Latin
// letter removed, in Unicode Normalization Form C. Text with nothing to fold
// is returned unchanged.
func FoldLatinAccents(s string) string {
	if !searchMayCarryLatinAccents(s) {
		return s
	}
	decomposed := norm.NFD.String(s)
	var folded strings.Builder
	folded.Grow(len(decomposed))
	changed := false
	latinBase := false
	for _, r := range decomposed {
		if unicode.Is(unicode.Mn, r) {
			if latinBase {
				changed = true
				continue
			}
			folded.WriteRune(r)
			continue
		}
		latinBase = unicode.Is(unicode.Latin, r)
		folded.WriteRune(r)
	}
	if !changed {
		return s
	}
	return norm.NFC.String(folded.String())
}

// searchMayCarryLatinAccents reports whether s holds a Latin letter outside
// ASCII or a combining mark, the only text FoldLatinAccents can change.
func searchMayCarryLatinAccents(s string) bool {
	for offset := 0; offset < len(s); offset++ {
		if s[offset] < utf8.RuneSelf {
			continue
		}
		r, size := utf8.DecodeRuneInString(s[offset:])
		if unicode.Is(unicode.Latin, r) || unicode.Is(unicode.Mn, r) {
			return true
		}
		offset += size - 1
	}
	return false
}

// searchFoldedText is lower with the accents on its Latin letters removed,
// or "" when that changes nothing, so a caller that already matched lower
// skips the second comparison.
func searchFoldedText(lower string) string {
	if folded := FoldLatinAccents(lower); folded != lower {
		return folded
	}
	return ""
}

// searchTextViews returns the spellings of lowered text a query term is also
// compared with, beside the text itself: the text in Normalization Form C,
// as query terms are, and the text with the accents on its Latin letters
// removed. A view equal to the text is left out, so ASCII text has none.
func searchTextViews(lower string) []string {
	if asciiString(lower) {
		return nil
	}
	var views []string
	if !norm.NFC.IsNormalString(lower) {
		views = append(views, norm.NFC.String(lower))
	}
	if folded := searchFoldedText(lower); folded != "" {
		views = append(views, folded)
	}
	return views
}

// searchUnspacedLetter reports whether r belongs to a script written without
// spaces between words.
func searchUnspacedLetter(r rune) bool {
	return unicode.In(r, unicode.Han, unicode.Hiragana, unicode.Katakana, unicode.Hangul)
}

// searchUnspacedContinuation reports whether r continues a run of unspaced
// letters without starting one: the prolonged sound mark (ー) and the kana
// iteration marks are modifier letters of the Common script, written inside
// Japanese words.
func searchUnspacedContinuation(r rune) bool {
	return unicode.Is(unicode.Lm, r) && unicode.Is(unicode.Common, r)
}

// searchUnspacedSegments returns the overlapping two-letter segments of every
// run of unspaced-script letters in token, in order of appearance. A run of one
// letter is its own segment. A token without such letters yields nothing. The
// token is expected in Normalization Form C, so a voiced kana is one letter.
func searchUnspacedSegments(token string) []string {
	var segments []string
	var run []rune
	flush := func() {
		switch {
		case len(run) == 1:
			segments = append(segments, string(run))
		case len(run) > 1:
			for index := 0; index+1 < len(run); index++ {
				segments = append(segments, string(run[index:index+2]))
			}
		}
		run = run[:0]
	}
	for _, r := range token {
		if searchUnspacedLetter(r) {
			run = append(run, r)
			continue
		}
		if len(run) > 0 && searchUnspacedContinuation(r) {
			run = append(run, r)
			continue
		}
		flush()
	}
	flush()
	return segments
}

// searchDerivedTokenVariants returns the spellings a token's variants imply
// but do not carry: each variant without the accents on its Latin letters,
// and the two-letter segments of the unspaced-script runs in the whole token
// (variants[0]). Both sides of a comparison derive them, so a query term and
// a name meet in either spelling. They are kept apart from the variants
// themselves so they add evidence without lengthening a region's token count.
// ASCII variants derive nothing.
func searchDerivedTokenVariants(variants []string) []string {
	if len(variants) == 0 || asciiString(variants[0]) {
		return nil
	}
	var derived []string
	for _, variant := range variants {
		if folded := searchFoldedText(variant); folded != "" {
			derived = append(derived, folded)
		}
	}
	derived = append(derived, searchUnspacedSegments(variants[0])...)
	return slices.DeleteFunc(derived, func(token string) bool {
		return slices.Contains(variants, token)
	})
}

// Git cannot fold accents, so its fixed-string preselection never lists a
// file that spells a term only with accents (`impôt` for `impot`). Every
// such spelling holds a letter or mark from searchLatinAccentLiterals, so a
// second fixed-string scan for their leading bytes (searchLatinAccentPrefixes),
// beside the term scan, lists every file that could. Of those the term scan did not already select, Git then keeps
// the ones a searchAccentTolerantPatterns expression matches: a term spelled
// with any accents on its letters, precomposed or not. No file is read to
// select them.
var (
	searchLatinAccentLiteralsOnce sync.Once
	searchLatinAccentLiteralList  []string
)

// searchLatinAccentLiterals returns, in code point order, every precomposed
// Latin letter that FoldLatinAccents changes and every combining mark those
// letters decompose to, derived from Go's Unicode tables.
func searchLatinAccentLiterals() []string {
	searchLatinAccentLiteralsOnce.Do(func() {
		marks := map[rune]bool{}
		visit := func(r rune) {
			letter := string(r)
			if r < utf8.RuneSelf || FoldLatinAccents(letter) == letter {
				return
			}
			searchLatinAccentLiteralList = append(searchLatinAccentLiteralList, letter)
			for _, part := range norm.NFD.String(letter) {
				if unicode.Is(unicode.Mn, part) {
					marks[part] = true
				}
			}
		}
		for _, span := range unicode.Latin.R16 {
			for r := rune(span.Lo); r <= rune(span.Hi); r += rune(span.Stride) {
				visit(r)
			}
		}
		for _, span := range unicode.Latin.R32 {
			for r := rune(span.Lo); r <= rune(span.Hi); r += rune(span.Stride) {
				visit(r)
			}
		}
		ordered := make([]rune, 0, len(marks))
		for mark := range marks {
			ordered = append(ordered, mark)
		}
		slices.Sort(ordered)
		for _, mark := range ordered {
			searchLatinAccentLiteralList = append(searchLatinAccentLiteralList, string(mark))
		}
	})
	return searchLatinAccentLiteralList
}

// searchQueryFoldsAccents reports whether some term could match text only
// once its accents are removed (searchAccentFoldTerms names them).
func searchQueryFoldsAccents(q searchQuery) bool {
	return len(searchAccentFoldTerms(q)) > 0
}

// searchAccentFoldTerms returns the terms an accented spelling can stand
// for: every ASCII term of two or more characters holding a letter that the
// matcher compares with folded text, inflections included (`cafes` also
// looks for `cafe`, which names `café`). An inferred abbreviation is matched
// by identifier tokens, which are not folded, so it is left out. `pi` names
// `pí`; a one-letter term (`x`) would match nearly every accented file, so it
// gets no accent scan.
func searchAccentFoldTerms(q searchQuery) []string {
	var terms []string
	for _, term := range q.inflections.patterns(q.terms) {
		if q.inferredAbbreviations[term] || len(term) < 2 || !asciiString(term) {
			continue
		}
		for index := 0; index < len(term); index++ {
			if character := lowerASCII(term[index]); character >= 'a' && character <= 'z' {
				terms = append(terms, term)
				break
			}
		}
	}
	return terms
}

var (
	searchLatinLetterVariantsOnce sync.Once
	searchLatinLetterVariants     [128][]string
	searchLatinMarkGroup          string
)

// searchAccentTolerantPatterns returns POSIX extended expressions, one per
// searchAccentFoldTerms term, that match the term in any case with any
// accents on its letters: each letter may be written as an accented
// precomposed letter that folds to it, and may be followed by combining marks.
// complete is false when the expressions for every term would exceed
// maxSearchGitAliasPatternBytes; the caller then admits every accented file
// rather than confirm a term in it.
func searchAccentTolerantPatterns(q searchQuery) (patterns []string, complete bool) {
	searchLatinLetterVariantsOnce.Do(func() {
		var marks []string
		for _, literal := range searchLatinAccentLiterals() {
			r, _ := utf8.DecodeRuneInString(literal)
			if unicode.Is(unicode.Mn, r) {
				marks = append(marks, literal)
				continue
			}
			folded := strings.ToLower(FoldLatinAccents(literal))
			if len(folded) == 1 && folded[0] >= 'a' && folded[0] <= 'z' {
				searchLatinLetterVariants[folded[0]] = append(searchLatinLetterVariants[folded[0]], literal)
			}
		}
		searchLatinMarkGroup = "(" + strings.Join(marks, "|") + ")*"
	})
	bytes := 0
	for _, term := range searchAccentFoldTerms(q) {
		var pattern strings.Builder
		for index := 0; index < len(term); index++ {
			character := lowerASCII(term[index])
			if character < 'a' || character > 'z' {
				pattern.WriteString(regexp.QuoteMeta(term[index : index+1]))
				continue
			}
			pattern.WriteString("(" + string(character) + "|" + strings.ToUpper(string(character)))
			for _, variant := range searchLatinLetterVariants[character] {
				pattern.WriteString("|" + variant)
			}
			pattern.WriteString(")" + searchLatinMarkGroup)
		}
		bytes += pattern.Len() + 4 // include the -e argument and terminators
		if bytes > maxSearchGitAliasPatternBytes {
			return nil, false
		}
		patterns = append(patterns, pattern.String())
	}
	return patterns, true
}

// searchAccentPending lists the accented files the term scan did not select.
func searchAccentPending(accented, selected []string) []string {
	if len(accented) == 0 {
		return nil
	}
	admitted := make(map[string]bool, len(selected))
	for _, path := range selected {
		admitted[path] = true
	}
	var pending []string
	for _, path := range accented {
		if !admitted[path] {
			pending = append(pending, path)
		}
	}
	return pending
}

var (
	searchLatinAccentPrefixesOnce sync.Once
	searchLatinAccentPrefixList   []string
)

// searchLatinAccentPrefixes returns the UTF-8 encodings of the
// searchLatinAccentLiterals without their last byte, deduplicated and
// sorted: a dozen byte strings, most of them not UTF-8 on their own. A file
// that holds no such string holds no accented Latin letter, and Git scans for
// a dozen fixed strings far faster than for hundreds.
func searchLatinAccentPrefixes() []string {
	searchLatinAccentPrefixesOnce.Do(func() {
		seen := map[string]bool{}
		for _, literal := range searchLatinAccentLiterals() {
			prefix := literal[:len(literal)-1]
			if !seen[prefix] {
				seen[prefix] = true
				searchLatinAccentPrefixList = append(searchLatinAccentPrefixList, prefix)
			}
		}
		slices.Sort(searchLatinAccentPrefixList)
	})
	return searchLatinAccentPrefixList
}

// searchAccentedFiles lists the files among paths in treeish (the tracked
// working tree when empty) that may spell a term with accents: text files that
// hold a searchLatinAccentPrefixes byte string, and files Git calls binary
// only by attribute (`-diff`, `binary`) that hold one, since the term scan
// keeps those as text too. One content scan reads the text files (-I); the
// attribute-binary files, found without reading content, get their own scan,
// usually of nothing. A file binary by content (an image, an archive) holds
// those bytes by chance and is left out: the scorer skips it anyway.
func searchAccentedFiles(ctx context.Context, repo, treeish string, paths []string) ([]string, error) {
	prefixes := searchLatinAccentPrefixes()
	text, err := gitutil.GrepTextPathsCaseSensitiveInFiles(ctx, repo, treeish, prefixes, paths)
	if err != nil {
		return nil, err
	}
	byAttribute, err := gitutil.AttributeBinaryPaths(ctx, repo, paths)
	if err != nil || len(byAttribute) == 0 {
		return text, err
	}
	var binary []string
	if treeish == "" {
		binary, err = gitutil.GrepWorktreePathsCaseSensitiveIncludingBinaryInFiles(ctx, repo, prefixes, byAttribute)
	} else {
		binary, err = gitutil.GrepTreePathsCaseSensitiveIncludingBinaryInFiles(ctx, repo, treeish, prefixes, byAttribute)
	}
	if err != nil {
		return nil, err
	}
	return appendUnique(text, binary...), nil
}
