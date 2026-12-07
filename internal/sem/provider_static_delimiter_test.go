package sem

import (
	"strings"
	"testing"
	"time"
)

func TestFindMatchingStaticDelimiterOffsets(t *testing.T) {
	tests := []struct {
		name  string
		expr  string
		start int
		open  rune
		close rune
		want  int
	}{
		{"nested parens", "f(a, (b))", 1, '(', ')', 8},
		{"multi-byte rune before start keeps byte offset", "é(a)", 2, '(', ')', 4},
		{"quote opened in prefix is ignored", "'(a)", 1, '(', ')', 3},
		{"backtick opened in prefix is ignored", "`x(a)", 2, '(', ')', 4},
		{"template expression after dollar-brace prefix", "${`${}`}", 1, '{', '}', 7},
		{"escaped quote inside string", "f(\"a\\\")\", b)", 1, '(', ')', 11},
		{"close paren inside template expression", "f(`${g(')')}`)", 1, '(', ')', 13},
		{"unmatched opener", "f(a(b)", 1, '(', ')', -1},
		{"start is not the opener", "f(a)", 0, '(', ')', -1},
		{"start past end", "f(a)", 9, '(', ')', -1},
		{"negative start", "f(a)", -1, '(', ')', -1},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if got := findMatchingStaticDelimiter(tt.expr, tt.start, tt.open, tt.close); got != tt.want {
				t.Fatalf("findMatchingStaticDelimiter(%q, %d) = %d, want %d", tt.expr, tt.start, got, tt.want)
			}
		})
	}
}

func TestFindMatchingStaticDelimiterDoesNotRescanPrefix(t *testing.T) {
	const repeats = 250000
	expr := strings.Repeat("a(1);", repeats)

	began := time.Now()
	for k := repeats - 4000; k < repeats; k++ {
		start := 5*k + 1
		if got := findMatchingStaticDelimiter(expr, start, '(', ')'); got != start+2 {
			t.Fatalf("findMatchingStaticDelimiter(start=%d) = %d, want %d", start, got, start+2)
		}
	}
	if elapsed := time.Since(began); elapsed > time.Second {
		t.Fatalf("4000 late-start calls on %d bytes took %v; the prefix is being rescanned", len(expr), elapsed)
	}

	if got := findMatchingStaticDelimiter(expr+"(", len(expr), '(', ')'); got != -1 {
		t.Fatalf("unmatched trailing opener = %d, want -1", got)
	}
}

func TestJSCallableArgumentIdentifiersScalesOnSingleLineBundle(t *testing.T) {
	src := "!function(){" + strings.Repeat("var a=fn(b);a&&a();", 26000) + "}();"

	began := time.Now()
	got := jsCallableArgumentIdentifiers(src)
	if elapsed := time.Since(began); elapsed > 2*time.Second {
		t.Fatalf("jsCallableArgumentIdentifiers on a %d-byte single line took %v", len(src), elapsed)
	}
	if _, ok := got["b"]; !ok || len(got) != 1 {
		t.Fatalf("identifiers = %v, want exactly {b}", got)
	}
}
