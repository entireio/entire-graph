package sem

import (
	"path/filepath"
	"strings"
)

// TestScopeEvidenceKind is the evidence kind on a TESTS relation whose source
// is a test by its enclosing scope rather than by its file path: a Rust
// #[test] function inside a #[cfg(test)] module, in a file such as src/lib.rs.
const TestScopeEvidenceKind = "test_scope"

// TestSupportEvidenceKind marks the source of a TESTS relation as test-support
// code by scope: any other function in a #[cfg(test)] module, such as a setup
// helper. It is test code, never a production caller, but not a test to run,
// so a relation carrying it never makes its source a covering test.
const TestSupportEvidenceKind = "test_support"

// TestScopedSymbolIDs returns the symbols that test-scope TESTS relations mark
// as test code, true for a test and false for test-support code. Path
// conventions cannot see them, so callers that separate tests from production
// code combine this set with IsConventionalTestPath.
func TestScopedSymbolIDs(relations []RelationRecord) map[string]bool {
	ids := map[string]bool{}
	for _, relation := range relations {
		if relation.Type != "TESTS" {
			continue
		}
		for _, evidence := range relation.Evidence {
			if evidence.Kind == TestScopeEvidenceKind || evidence.Kind == TestSupportEvidenceKind {
				ids[relation.FromID] = ids[relation.FromID] || evidence.Kind == TestScopeEvidenceKind
				break
			}
		}
	}
	return ids
}

// IsTestSupportRelation reports a TESTS relation that only marks its source as
// test-support code. It names no test, so consumers looking for tests to run
// skip it.
func IsTestSupportRelation(relation RelationRecord) bool {
	return relation.Type == "TESTS" && len(relation.Evidence) > 0 && relation.Evidence[0].Kind == TestSupportEvidenceKind
}

// isTestScopeMarker reports a TESTS relation whose first evidence item marks
// its source as test code by scope, as the Rust engine emits it.
func isTestScopeMarker(relation RelationRecord) bool {
	if relation.Type != "TESTS" || len(relation.Evidence) == 0 {
		return false
	}
	kind := relation.Evidence[0].Kind
	return kind == TestScopeEvidenceKind || kind == TestSupportEvidenceKind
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
		strings.HasSuffix(lowerBase, "_test.rs") || strings.HasSuffix(lowerBase, "_tests.rs") ||
		lowerBase == "tests.blood" ||
		strings.HasSuffix(lowerBase, "_tests.blood") || strings.HasSuffix(lowerBase, "_spec.blood") {
		return true
	}

	extension := filepath.Ext(base)
	stem := strings.TrimSuffix(base, extension)
	return strings.HasSuffix(stem, "Test") ||
		strings.HasSuffix(stem, "Tests") ||
		strings.HasSuffix(stem, "TestCase")
}
