package sem

import (
	"path/filepath"
	"strings"
)

// TestScopeEvidenceKind is the evidence kind on a TESTS relation whose source
// is test code by its enclosing scope rather than by its file path: a Rust
// function inside a #[cfg(test)] module, in a file such as src/lib.rs.
const TestScopeEvidenceKind = "test_scope"

// TestScopedSymbolIDs returns the symbols that test-scope TESTS relations mark
// as test code. Path conventions cannot see them, so callers that separate
// tests from production code combine this set with IsConventionalTestPath.
func TestScopedSymbolIDs(relations []RelationRecord) map[string]bool {
	ids := map[string]bool{}
	for _, relation := range relations {
		if relation.Type != "TESTS" {
			continue
		}
		for _, evidence := range relation.Evidence {
			if evidence.Kind == TestScopeEvidenceKind {
				ids[relation.FromID] = true
				break
			}
		}
	}
	return ids
}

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
		lowerBase == "test.rs" || lowerBase == "tests.rs" ||
		strings.HasSuffix(lowerBase, "_test.rs") || strings.HasSuffix(lowerBase, "_tests.rs") {
		return true
	}

	extension := filepath.Ext(base)
	stem := strings.TrimSuffix(base, extension)
	return strings.HasSuffix(stem, "Test") ||
		strings.HasSuffix(stem, "Tests") ||
		strings.HasSuffix(stem, "TestCase")
}
