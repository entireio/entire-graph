package identity

import (
	_ "embed"
	"fmt"
	"maps"
	"slices"
	"sort"
	"strings"
	"sync"
)

// The language registry is also checked by the Rust build.
//
//go:embed families.txt
var familyManifest string

// FamilyManifest returns the exact table embedded by the host.
func FamilyManifest() string { return familyManifest }

// Map every independently versioned extractor exactly once, including
// those embedded in another format.
var registeredFamilies = sync.OnceValues(func() (map[string]bool, error) {
	return parseFamilyManifest(familyManifest)
})

// FamilyNames returns a copy of the registered names in lexical order.
func FamilyNames() ([]string, error) {
	families, err := registeredFamilies()
	if err != nil {
		return nil, err
	}
	return slices.Sorted(maps.Keys(families)), nil
}

func parseFamilyManifest(manifest string) (map[string]bool, error) {
	languages := Current().Languages
	families := make(map[string]bool)
	for line := range strings.Lines(manifest) {
		family, members, ok := strings.Cut(strings.TrimSuffix(strings.TrimSuffix(line, "\n"), "\r"), "|")
		if !ok || family == "" || family == "off" || family == "all" || families[family] {
			return nil, fmt.Errorf("invalid or duplicate graph family %q", family)
		}
		for _, r := range family {
			if r != '_' && (r < 'a' || r > 'z') {
				return nil, fmt.Errorf("invalid graph family %q", family)
			}
		}
		families[family] = true
		for language := range strings.SplitSeq(members, ",") {
			if _, ok := languages[language]; !ok {
				return nil, fmt.Errorf("unknown or duplicate language %q in graph family %q", language, family)
			}
			delete(languages, language)
		}
	}
	if len(languages) != 0 {
		var missing []string
		for language := range languages {
			missing = append(missing, language)
		}
		sort.Strings(missing)
		return nil, fmt.Errorf("languages without a graph family: %s", strings.Join(missing, ", "))
	}
	return families, nil
}
