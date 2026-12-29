package sem

import (
	"fmt"
	"os"
	"slices"
	"strings"
	"sync/atomic"
)

const extensionAliasesEnv = "ENTIRE_GRAPH_EXTENSION_ALIASES"

type extensionAliases struct {
	raw, key string
	specs    map[string]languageSpec
	err      error
}

// Keep one immutable translation per engine. The tree identity pass asks both
// engines about each path, and a later invocation can change the setting.
var rustAliases, goAliases atomic.Pointer[extensionAliases]

func configuredAliases(rustEnabled func() bool) extensionAliases {
	raw := strings.TrimSpace(os.Getenv(extensionAliasesEnv))
	if raw == "" {
		return extensionAliases{}
	}
	rust := rustEnabled()
	cache := &goAliases
	if rust {
		cache = &rustAliases
	}
	if current := cache.Load(); current != nil && current.raw == raw {
		return *current
	}
	a := extensionAliases{raw: raw}
	a.specs, a.key, a.err = parseExtensionAliases(raw, rust)
	cache.Store(&a)
	return a
}

// ValidateExtensionAliases rejects a malformed setting before issuing a query
// or reading any cached answer.
func ValidateExtensionAliases() error {
	return configuredAliases(RustEngineEnabled).err
}

func parseExtensionAliases(raw string, rust bool) (map[string]languageSpec, string, error) {
	// A language may have several suffixes with distinct grammars (.ts and
	// .tsx, for example). Prefer the first in lexical order, never map order.
	specs := languageSpecsForEngine(rust)
	languages := make(map[string]languageSpec)
	for _, ext := range sortedKeysOf(specs) {
		spec := specs[ext]
		name := strings.ToLower(spec.language)
		if _, ok := languages[name]; !ok && supportsSemanticExtractionForEngine(spec, rust) {
			languages[name] = spec
		}
	}

	aliases := make(map[string]languageSpec)
	var entries []string
	for item := range strings.SplitSeq(raw, ",") {
		left, right, ok := strings.Cut(item, "=")
		ext := strings.ToLower(strings.TrimSpace(left))
		if !ok || !validAliasExtension(ext) {
			return nil, "", fmt.Errorf("%s expects comma-separated .extension=Language pairs", extensionAliasesEnv)
		}
		if _, known := builtinLanguageForPath("file"+ext, func() bool { return true }); known {
			return nil, "", fmt.Errorf("%s cannot replace a built-in extension %s", extensionAliasesEnv, ext)
		}
		if _, duplicate := aliases[ext]; duplicate {
			return nil, "", fmt.Errorf("%s repeats extension %s", extensionAliasesEnv, ext)
		}
		spec, ok := languages[strings.ToLower(strings.TrimSpace(right))]
		if !ok {
			return nil, "", fmt.Errorf("%s requires a supported semantic language for %s", extensionAliasesEnv, ext)
		}
		aliases[ext] = spec
		entries = append(entries, ext+"="+spec.language)
	}
	slices.Sort(entries)
	return aliases, strings.Join(entries, ","), nil
}

func validAliasExtension(ext string) bool {
	if len(ext) < 2 || ext[0] != '.' {
		return false
	}
	for _, r := range ext[1:] {
		if !(r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || r == '_' || r == '-' || r == '+') {
			return false
		}
	}
	return true
}
