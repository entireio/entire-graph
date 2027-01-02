package sem

import (
	"fmt"
	"strings"
	"testing"
)

// goRouteInlineLineFixture is a Go file of n one-line functions, each registering one inline
// handler, joined by eol, with or without a trailing newline. Function k (1-based) is on line k+1.
func goRouteInlineLineFixture(n int, eol string, trailing bool) string {
	var b strings.Builder
	b.WriteString(`package p; import "net/http"`)

	for k := 1; k <= n; k++ {
		b.WriteString(eol)
		fmt.Fprintf(&b, `func reg%d() { http.HandleFunc("/r%d", func(w http.ResponseWriter, r *http.Request) {}) }`, k, k)

	}
	if trailing {
		b.WriteString(eol)
	}
	return b.String()
}

func goRouteInlineRelationsFor(t testing.TB, content string) []expressRouteRelation {
	t.Helper()
	snap := fixtureCoreSnapshot(t, "test", "routes.go", content)
	symbols := map[string]SymbolRecord{}
	for _, symbol := range snap.Symbols {
		symbols[symbol.ID] = symbol
	}
	var inline []expressRouteRelation
	for _, edge := range snap.Relations {
		if edge.Type == "HANDLES_ROUTE" {
			inline = append(inline, expressRouteRelation{Handler: symbols[edge.FromID], Route: strings.TrimPrefix(edge.ToID, "external:route:")})
		}
	}
	return inline
}

// The binary-search line lookup gives, at every byte offset, the line the old per-registration
// newline count gave: on CRLF text, on text without a trailing newline, and on empty text.
func TestGoRouteInlineLineLookupMatchesNewlineCount(t *testing.T) {
	t.Parallel()
	crlf := goRouteInlineLineFixture(5, "\r\n", true)
	bare := goRouteInlineLineFixture(5, "\n", false)
	for name, content := range map[string]string{"crlf": crlf, "no trailing newline": bare, "crlf no trailing newline": strings.TrimSuffix(crlf, "\r\n"), "empty": "", "only newlines": "\n\r\n\n"} {
		newlines := newlineOffsets(content)
		for offset := 0; offset <= len(content); offset++ {
			if got, want := lineAtOffset(newlines, offset), 1+strings.Count(content[:offset], "\n"); got != want {
				t.Fatalf("%s: offset %d: line %d, want %d", name, offset, got, want)
			}
		}
	}
}

// Check the handler identity and line emitted by the production graph.
func TestGoHTTPRouteRelationsInlineLinesCRLFAndNoTrailingNewline(t *testing.T) {
	t.Parallel()
	for _, c := range []struct {
		name     string
		eol      string
		trailing bool
	}{
		{"crlf", "\r\n", true},
		{"crlf no trailing newline", "\r\n", false},
		{"lf no trailing newline", "\n", false},
	} {
		const count = 200
		content := goRouteInlineLineFixture(count, c.eol, c.trailing)
		inline := goRouteInlineRelationsFor(t, content)
		if len(inline) != count {
			t.Fatalf("%s: %d inline relations, want %d", c.name, len(inline), count)
		}
		for _, relation := range inline {
			var k int
			if _, err := fmt.Sscanf(relation.Route, "/r%d", &k); err != nil {
				t.Fatalf("%s: unexpected route %q", c.name, relation.Route)
			}
			at := strings.Index(content, fmt.Sprintf(`http.HandleFunc("/r%d"`, k))
			oldLine := 1 + strings.Count(content[:at], "\n")
			if want := fmt.Sprintf("reg%d", k); relation.Handler.Name != want || relation.Handler.StartLine != oldLine {
				t.Fatalf("%s: route %s attributed to %s (line %d), want %s (line %d)", c.name, relation.Route, relation.Handler.Name, relation.Handler.StartLine, want, oldLine)
			}
		}
	}
}

// Exercise the complete route pipeline with many registrations in one body.
func BenchmarkGoHTTPRouteRelationsManyInline(b *testing.B) {
	const n = 20000
	var src strings.Builder
	src.WriteString("package p\nimport \"net/http\"\nfunc register() {\n")
	for k := 0; k < n; k++ {
		fmt.Fprintf(&src, "\thttp.HandleFunc(\"/r%d\", func(w http.ResponseWriter, r *http.Request) {})\n", k)
	}
	src.WriteString("}\n")
	content := src.String()
	b.SetBytes(int64(len(content)))
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if inline := goRouteInlineRelationsFor(b, content); len(inline) != n {
			b.Fatalf("%d inline relations, want %d", len(inline), n)
		}
	}
}
