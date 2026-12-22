package sem

import (
	"path/filepath"
	"strings"
)

// IsConventionalTestPath identifies file endpoints omitted by --exclude-tests.
// The JS/TS scan uses the same rule to classify specs and reject test targets.
func IsConventionalTestPath(path string) bool {
	clean := strings.Trim(filepath.ToSlash(filepath.Clean(path)), "/")
	if clean == "" || clean == "." {
		return false
	}
	parts := strings.Split(clean, "/")
	for _, part := range parts[:len(parts)-1] {
		switch strings.ToLower(part) {
		case "test", "tests", "__tests__", "spec", "specs", "testdata":
			return true
		}
	}

	base := parts[len(parts)-1]
	lowerBase := strings.ToLower(base)
	if strings.Contains(lowerBase, ".test.") || strings.Contains(lowerBase, ".spec.") {
		return true
	}
	if strings.HasSuffix(lowerBase, "_test.go") ||
		strings.HasSuffix(lowerBase, "_test.py") ||
		strings.HasPrefix(lowerBase, "test_") && strings.HasSuffix(lowerBase, ".py") ||
		strings.HasSuffix(lowerBase, "_spec.rb") ||
		lowerBase == "test.rs" || lowerBase == "tests.rs" {
		return true
	}

	extension := filepath.Ext(base)
	stem := strings.TrimSuffix(base, extension)
	return strings.HasSuffix(stem, "Test") ||
		strings.HasSuffix(stem, "Tests") ||
		strings.HasSuffix(stem, "TestCase")
}
