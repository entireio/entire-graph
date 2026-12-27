package redact

import (
	_ "embed"
	"encoding/json"
	"strings"
	"unicode"

	"golang.org/x/text/unicode/norm"
)

// The Rust signature redactor includes this same file at compile time.
// Nouns may span words (mot_de_passe, motDePasse, motdepasse). Plurals
// are explicit because bare "tokens" is often a count or collection.
//
//go:embed credential-names.json
var nameRules []byte

type nameSet struct {
	mask    map[string]bool
	longest int
}

var credentialNames = func() nameSet {
	var rules struct {
		Nouns, Metadata []string
	}
	if err := json.Unmarshal(nameRules, &rules); err != nil || len(rules.Nouns) == 0 {
		return nameSet{}
	}
	names := nameSet{mask: make(map[string]bool)}
	add := func(terms []string, mask bool) {
		for _, term := range terms {
			key := strings.ReplaceAll(term, "_", "")
			names.mask[key] = mask
			names.longest = max(names.longest, len(key))
		}
	}
	add(rules.Nouns, true)
	add(rules.Metadata, false)
	return names
}()

// SecretName reports whether a whole word or compound names a credential.
// A phrase such as token_type exempts only that noun. A later credential
// in the same name still counts. The longest rule bounds each lookahead.
func SecretName(name string) bool {
	if credentialNames.mask == nil {
		// A broken embedded vocabulary must never expose a credential.
		return true
	}
	words := nameWords(name)
	for i := range words {
		key := ""
		mask := false
		for j := i; j < len(words) && len(key)+len(words[j]) <= credentialNames.longest; j++ {
			key += words[j]
			if match, found := credentialNames.mask[key]; found {
				mask = match // The longest phrase wins at this position.
			}
		}
		if mask {
			return true
		}
	}
	return false
}

// Preserve case until camel-case and acronym boundaries have been found.
// The ASCII transition also retains the original passwordé protection.
func nameWords(name string) []string {
	chars := []rune(norm.NFKC.String(name))
	var words []string
	start := 0
	for i, r := range chars {
		letter := unicode.IsLetter(r) || unicode.IsMark(r)
		if i > start && (!letter || nameBoundary(chars, i)) {
			words = append(words, string(chars[start:i]))
			start = i
		}
		if !letter {
			start = i + 1
		}
	}
	if start < len(chars) {
		words = append(words, string(chars[start:]))
	}
	for i := range words {
		words[i] = strings.ToLower(words[i])
	}
	return words
}

func nameBoundary(chars []rune, i int) bool {
	prev, r := chars[i-1], chars[i]
	return (prev <= unicode.MaxASCII) != (r <= unicode.MaxASCII) ||
		unicode.IsUpper(r) && (unicode.IsLower(prev) ||
			unicode.IsUpper(prev) && i+1 < len(chars) && unicode.IsLower(chars[i+1]))
}
