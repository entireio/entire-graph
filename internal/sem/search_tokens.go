package sem

import (
	"iter"
	"slices"
	"strings"
	"unicode"
)

// searchSourceTokens streams the matches of searchSourceWordPattern with
// their variants. The variant slice is scratch valid only until the next
// iteration. Keep the original text for ASCII-fragment evidence in mixed
// identifiers. The source pattern accepts all numbers, while variants use
// decimal digits only.
func searchSourceTokens(text string) iter.Seq2[string, []string] {
	return func(yield func(string, []string) bool) {
		var scratch [8]string
		start := -1
		for i, r := range text {
			if unicode.IsLetter(r) || unicode.IsNumber(r) || unicode.IsMark(r) ||
				r == '_' || r == '.' || r == '/' || r == ':' || r == '+' || r == '#' || r == '-' {
				if start < 0 {
					start = i
				}
			} else if start >= 0 {
				raw := text[start:i]
				if !yield(raw, searchTokenVariantsInto(scratch[:0], raw)) {
					return
				}
				start = -1
			}
		}
		if start >= 0 {
			raw := text[start:]
			yield(raw, searchTokenVariantsInto(scratch[:0], raw))
		}
	}
}

func searchTokenVariants(raw string) []string {
	return searchTokenVariantsInto(nil, raw)
}

func searchTokenVariantsInto(dst []string, raw string) []string {
	raw = strings.Trim(raw, "./:-")
	if raw == "" {
		return nil
	}
	if !asciiString(raw) {
		// Unicode case conversion can change byte offsets.
		return searchUnicodeTokenVariants(raw)
	}
	// Lowercase once and slice by the boundaries in the original spelling.
	// Order matters: the whole identifier is weighted first, followed by
	// punctuation-separated segments and finally their camel-case parts.
	lower := strings.ToLower(raw)
	dst = append(dst, lower)
	start := 0
	for i := 0; i <= len(raw); i++ {
		if i < len(raw) && asciiSearchAlnum(raw[i]) {
			continue
		}
		if start < i && i-start < len(raw) {
			dst = append(dst, lower[start:i])
		}
		start = i + 1
	}
	if raw != lower {
		start = 0
		split := false
		for i := 0; i <= len(raw); i++ {
			if i == len(raw) || !asciiSearchAlnum(raw[i]) {
				if split {
					dst = append(dst, lower[start:i])
				}
				split = false
				start = i + 1
				continue
			}
			if i == start || raw[i] == lower[i] {
				continue
			}
			// A capital follows a lowercase letter or digit, or starts
			// a new word after an acronym, except for plurals like IDs.
			if raw[i-1] != lower[i-1] && (!asciiSearchLowerAt(raw, i+1) ||
				raw[i+1] == 's' && !asciiSearchLowerAt(raw, i+2)) {
				continue
			}
			dst = append(dst, lower[start:i])
			start = i
			split = true
		}
	}
	if len(dst) <= 1 {
		return dst
	}
	// Avoid a map for short names, but keep long inputs linear.
	if len(dst) > 8 {
		return appendUnique(dst[:0], dst...)
	}
	out := dst[:0]
	for _, token := range dst {
		if !slices.Contains(out, token) {
			out = append(out, token)
		}
	}
	return out
}

func asciiSearchAlnum(b byte) bool {
	return b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z' || b >= '0' && b <= '9'
}

func asciiSearchLowerAt(s string, i int) bool {
	return i < len(s) && 'a' <= s[i] && s[i] <= 'z'
}
