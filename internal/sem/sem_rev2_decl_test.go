package sem

import (
	"strings"
	"testing"
)

// REV2 finder sweep: for each shape, the index DeclarationLineIndex picks vs the real declaration.
func TestRev2FinderLanguages(t *testing.T) {
	for _, c := range finderLanguageCases() {
		lines := strings.Split(c.src, "\n")
		got, ok := DeclarationLineIndex(lines, 0, len(lines)-1, c.symbol)
		if !ok || got != c.want {
			t.Errorf("%s: declaration index = %d (found %t), want %d", c.name, got, ok, c.want)
		}
	}
}

// REV2: the tail tersify replaces a focus window that SHOWED the real declaration with one at a
// wrongly picked line, so the demoted row no longer prints its declaration (no heads guard here).
func TestRev2TersifyDropsRealDeclOnWrongPick(t *testing.T) {
	cases := []struct {
		name, symbol string
		src          string
		real, focus  int // 0-based
	}{
		{"py-decorator-trailing-comment", "fetch", "@retry  # fetch() may raise\n@lru_cache()\ndef fetch(url, timeout):\n    r = get(url, timeout)\n    return r.json()\n    # end", 2, 2},
		{"cs-lazy-property", "Options", "    public Options Options\n    {\n        get { return _options ??= new Options(); }\n    }\n", 0, 0},
		{"ruby-self-hashkey", "config", "def self.config\n  @config ||= Config.load(config: path)\n  @config.freeze\nend", 0, 0},
	}
	for _, c := range cases {
		lines := strings.Split(strings.TrimSuffix(c.src, "\n"), "\n")
		first := 100
		r := SearchResult{FilePath: "x", StartLine: first, EndLine: first + len(lines) - 1, FocusLine: first + c.focus,
			SnippetStartLine: first, SnippetEndLine: first + len(lines) - 1, SymbolStartLine: first,
			SymbolEndLine: first + len(lines) - 1, SymbolName: c.symbol, Snippet: strings.Join(lines, "\n")}
		old := tersifySearchResult(r, 2)
		neu := tersifySearchResultKeepingDeclaration(r, 2)
		oldHas := strings.Contains(old.Snippet, lines[c.real])
		newHas := strings.Contains(neu.Snippet, lines[c.real])
		t.Logf("%s: old [%d-%d] shows real=%v; new [%d-%d] shows real=%v\n  old: %q\n  new: %q", c.name,
			old.SnippetStartLine, old.SnippetEndLine, oldHas, neu.SnippetStartLine, neu.SnippetEndLine, newHas, old.Snippet, neu.Snippet)
		if oldHas && !newHas {
			t.Errorf("DEFECT %s: demoted row showed its declaration before and drops it now", c.name)
		}
	}
}

// A lazy getter must not displace the absorbed C# property's declaration.
func TestRev2MergedDeclLinesCSharpLazyProperty(t *testing.T) {
	span := mergedLazyProperty(t, 0)
	if len(span.MergedDeclLines) != 1 || span.MergedDeclLines[0] != 40 {
		t.Fatalf("declaration lines=%v, want the property at line 40", span.MergedDeclLines)
	}
}
