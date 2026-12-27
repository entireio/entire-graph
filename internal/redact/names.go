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
	mask, qualifiers map[string]bool
	suffixes         []string
	longest          int
}

var credentialNames = func() nameSet {
	var rules struct {
		Suffixes, Nouns, Metadata, Qualifiers []string
	}
	if err := json.Unmarshal(nameRules, &rules); err != nil || len(rules.Nouns) == 0 || len(rules.Suffixes) == 0 {
		return nameSet{}
	}
	names := nameSet{mask: make(map[string]bool), qualifiers: make(map[string]bool)}
	for _, term := range rules.Qualifiers {
		names.qualifiers[term] = true
	}
	add := func(terms []string, mask bool) {
		for _, term := range terms {
			key := strings.ReplaceAll(term, "_", "")
			names.mask[key] = mask
			names.longest = max(names.longest, len(key))
		}
	}
	add(rules.Suffixes, true)
	for _, term := range rules.Suffixes {
		names.suffixes = append(names.suffixes, strings.ReplaceAll(term, "_", ""))
	}
	add(rules.Nouns, true)
	add(rules.Metadata, false)
	return names
}()

// SecretName keeps the original English suffix rule and also recognizes a
// credential word or compound anywhere in a name.
// A phrase such as token_type exempts only that noun. A later credential
// in the same name still counts. The longest rule bounds each lookahead.
func SecretName(name string) bool {
	if credentialNames.mask == nil {
		// A broken embedded vocabulary must never expose a credential.
		return true
	}
	normalized := norm.NFKC.String(name)
	if credentialSuffix(name) || normalized != name && credentialSuffix(normalized) {
		return true
	}
	words := nameWords(normalized)
	for i := range words {
		key := ""
		mask := false
		for j := i; j < len(words) && len(key)+len(words[j]) <= credentialNames.longest; j++ {
			key += words[j]
			if match, found := credentialNames.mask[key]; found {
				// Qualifiers describe the immediately preceding noun only.
				// A longer phrase here, or another noun later, can still mask.
				mask = match && (j+1 == len(words) || !credentialNames.qualifiers[words[j+1]])
			}
		}
		if mask {
			return true
		}
	}
	return false
}

// Retain the old ASCII folding even when normalization would compose a
// letter with a combining mark. The suffix list spells out the old optional
// trailing s (including after creds), and keeps bare tokens out.
func credentialSuffix(name string) bool {
	var folded strings.Builder
	for i := 0; i < len(name); i++ {
		c := name[i]
		if c >= 'A' && c <= 'Z' {
			c += 'a' - 'A'
		}
		if c >= 'a' && c <= 'z' || c >= '0' && c <= '9' {
			folded.WriteByte(c)
		}
	}
	for _, suffix := range credentialNames.suffixes {
		if strings.HasSuffix(folded.String(), suffix) {
			return true
		}
	}
	return false
}

// Preserve case until camel-case and acronym boundaries have been found.
// The ASCII transition also retains the original passwordé protection.
func nameWords(name string) []string {
	chars := []rune(name)
	var words []string
	start := 0
	for i, r := range chars {
		letter := unicode.IsLetter(r) || unicode.IsMark(r)
		// Han, kana and Hangul compounds often have no separators. Feed
		// these characters to the same bounded longest-phrase lookup, so
		// 数据库密码 matches 密码 but 数据库密码长度 keeps its metadata rule.
		unsegmented := letter && (r >= 0x3040 && r <= 0x30ff ||
			r >= 0x3400 && r <= 0x9fff || r >= 0xac00 && r <= 0xd7a3)
		if i > start && (!letter || unsegmented || nameBoundary(chars, i)) {
			words = append(words, string(chars[start:i]))
			start = i
		}
		if unsegmented {
			words = append(words, string(r))
		}
		if !letter || unsegmented {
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
