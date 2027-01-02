package sem

import (
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
)

const extensionAliasesEnv = "ENTIRE_GRAPH_EXTENSION_ALIASES"

type extensionAliases struct {
	raw, key string
	targets  map[string]extensionTarget
	err      error
}

type extensionTarget struct {
	spec languageSpec
	ext  string // Built-in suffix for import dispatch. Never used as the file's name.
}

var aliasCache atomic.Pointer[extensionAliases]

func configuredAliases() extensionAliases {
	raw := strings.TrimSpace(os.Getenv(extensionAliasesEnv))
	if raw == "" {
		return extensionAliases{}
	}
	cache := &aliasCache
	if current := cache.Load(); current != nil && current.raw == raw {
		return *current
	}
	a := extensionAliases{raw: raw}
	a.targets, a.key, a.err = parseExtensionAliases(raw)
	cache.Store(&a)
	return a
}

// ValidateExtensionAliases rejects a malformed setting before issuing a query
// or reading any cached answer.
func ValidateExtensionAliases() error {
	return configuredAliases().err
}

// Import scanning and module resolution need the parser's extension, while
// file IDs, directory lookups and evidence must keep the original path.
func importExtension(path string) string {
	if alias := configuredAliases().importAlias(path); alias != "" {
		return alias
	}
	return strings.ToLower(filepath.Ext(path))
}

func (a extensionAliases) importAlias(path string) string {
	if len(a.targets) == 0 {
		return ""
	}
	target, ok := a.targets[strings.ToLower(filepath.Ext(path))]
	if !ok {
		return ""
	}
	// A special filename such as Dockerfile.custom takes precedence.
	if _, builtin := builtinLanguageForPath(path); builtin {
		return ""
	}
	return target.ext
}

func parseExtensionAliases(raw string) (map[string]extensionTarget, string, error) {
	// Prefer a suffix with an import scanner. Break ties lexically, so
	// languages with several suffixes (.ts and .tsx) route consistently.
	specs := builtinLanguageSpecs()
	languages := make(map[string]extensionTarget)
	for _, ext := range sortedKeysOf(specs) {
		spec := specs[ext]
		name := strings.ToLower(spec.language)
		previous, ok := languages[name]
		if ok && (importScanners[previous.ext] != nil || importScanners[ext] == nil) {
			continue
		}
		if supportsSemanticExtraction(spec) {
			languages[name] = extensionTarget{spec, ext}
		}
	}

	aliases := make(map[string]extensionTarget)
	var entries []string
	for item := range strings.SplitSeq(raw, ",") {
		left, right, ok := strings.Cut(item, "=")
		ext := strings.ToLower(strings.TrimSpace(left))
		if !ok || !validAliasExtension(ext) {
			return nil, "", fmt.Errorf("%s expects comma-separated .extension=Language pairs", extensionAliasesEnv)
		}
		if _, known := builtinLanguageForPath("file" + ext); known {
			return nil, "", fmt.Errorf("%s cannot replace a built-in extension %s", extensionAliasesEnv, ext)
		}
		if _, duplicate := aliases[ext]; duplicate {
			return nil, "", fmt.Errorf("%s repeats extension %s", extensionAliasesEnv, ext)
		}
		target, ok := languages[strings.ToLower(strings.TrimSpace(right))]
		if !ok {
			return nil, "", fmt.Errorf("%s requires a supported semantic language for %s", extensionAliasesEnv, ext)
		}
		aliases[ext] = target
		entries = append(entries, ext+"="+target.spec.language)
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
