package sem

import (
	"strings"
	"testing"
)

// Issue #409: a bare `&` in JSX text is valid JSX (TypeScript and Babel keep it
// as text), but the bundled grammars reject it, so valid .tsx/.jsx/.js files
// were reported as E_PARSE_ERROR and skipped downstream. Each case failed to
// parse before the reparse; each must now parse cleanly in every JSX-bearing
// grammar route and keep every declaration.
func TestJSXBareAmpersandParses(t *testing.T) {
	t.Parallel()
	// Each entry is what an exported function component named Component returns.
	returns := []string{
		"<p>Terms & Privacy</p>",
		"(\n    <nav>\n      <a href=\"/terms\">Terms</a> & <a href=\"/privacy\">Privacy</a>\n    </nav>\n  )",
		"<span>&</span>",
		"<code>a && b</code>",
		"<p>R&D {format(n)} more</p>",
		"<p>x &amp; y & z &#38; w</p>",
		"(\n    <p>\n      Line one &\n      line two\n    </p>\n  )",
		// These two derail recovery: on the unmasked source the opening tag
		// lands in an ERROR at program level, not under a jsx_element.
		"<p>Tom & Jerry & Co</p>",
		"<p>&nbsp and more</p>",
		// The grammar caps a decimal reference at five digits, so an emoji
		// written as one (&#128276; is a bell) fails like a bare `&`; React's
		// fixtures/flight-ssr-bench components hit this.
		"<span>&#128276;</span>",
		// Attribute strings: a URL query string, several in one value, and an
		// attribute beside JSX text.
		"<link href=\"https://fonts.example/css?family=Inter&display=swap\" rel=\"stylesheet\" />",
		"<a href='/s?q=1&page=2&sort=new'>next</a>",
		"<a title=\"R&D\">Q & A</a>",
	}
	type fixture struct {
		src   string
		names []string
	}
	fixtures := []fixture{
		{src: "export const Faq = () => <>Q & A</>\n", names: []string{"Faq"}},
		// Two derailing elements: the second is only recognised as JSX once
		// the first is masked, so this needs more than one pass.
		{
			src: "export function First() {\n  return <p>Tom & Jerry & Co</p>\n}\n" +
				"export class Second {\n  render() {\n    return <i>Q & A & more</i>\n  }\n}\n" +
				"export function Third() {\n  return <b>&nbsp and</b>\n}\n",
			names: []string{"First", "Second", "Second.render", "Third"},
		},
	}
	// Recovery can place the first character reference directly under an
	// ERROR and swallow the following declaration. Keep the reference and
	// continue scanning the text after it.
	for _, text := range []string{"&amp;&X & Y", "&a;&#999999;&amp;"} {
		fixtures = append(fixtures, fixture{
			src:   "export function Component() { return <p>" + text + "</p>; }\nexport function After() {}\n",
			names: []string{"Component", "After"},
		})
	}
	for _, jsx := range returns {
		fixtures = append(fixtures, fixture{
			src:   "export function Component() {\n  return " + jsx + "\n}\n",
			names: []string{"Component"},
		})
	}
	// .tsx parses with the TSX grammar plus the TSX mask, .jsx with the TSX
	// grammar, .js with tree-sitter-javascript, and Flow-typed .js with the TSX
	// grammar plus the Flow mask.
	routes := []struct {
		path   string
		prefix string
	}{
		{"Page.tsx", ""},
		{"Page.jsx", ""},
		{"page.js", ""},
		{"flow.js", "// @flow\n"},
	}
	for _, tc := range fixtures {
		for _, route := range routes {
			requireJSXAmpersandRouteParses(t, route.path, route.prefix+tc.src, tc.names)
		}
	}
	requireCoreRevisionPast(t, "10", "the bare-ampersand correction")
}

// requireJSXAmpersandRouteParses checks one fixture on one route: the raw parse
// has errors, so the fixture pins the reparse, and the full parse is clean and
// keeps every name in names.
func requireJSXAmpersandRouteParses(t *testing.T, path, src string, names []string) {
	t.Helper()

	entities := requireNoTSParseError(t, path, src)
	got := map[string]bool{}
	for _, e := range entities {
		got[e.Name] = true
	}
	for _, want := range names {
		if !got[want] {
			t.Errorf("%s %q: %s missing from %+v", path, src, want, entities)
		}
	}
}

// A real syntax error elsewhere in the file still fails the parse, and its
// detail names that error rather than the masked ampersand.
func TestJSXBareAmpersandKeepsRealParseErrors(t *testing.T) {
	t.Parallel()
	src := "export function Footer() {\n  return <p>Terms & Privacy</p>\n}\nfunction broken( {\n"
	_, _, status := fixtureParser{}.ParseWithStatus("Footer.tsx", src)
	if !status.ParseError || status.Code != "E_PARSE_ERROR" {
		t.Fatalf("status = %+v, want E_PARSE_ERROR", status)
	}
	if strings.Contains(status.Detail, "& Privacy") {
		t.Fatalf("detail still blames the JSX text ampersand: %s", status.Detail)
	}
}
