package sem

import (
	"reflect"
	"strings"
	"testing"
)

func TestHTTPClientLinePreservesSignals(t *testing.T) {
	// A client signal alone can qualify a path literal on the same line.
	for _, signal := range []string{
		"fetch (url)", "axios url:", "requests .", "httpx", "http:: put(url)",
		"HTTP.Get", "client.HeadAsync(url)", "client.GetFromJsonAsync<User>(url)",
		"client.PostAsJsonAsync(url)", "HttpClient", "restTemplate", "WebClient",
		"got(url)", "ky(url)", "requeſts.", "\xffaxios\x80",
		// The regexp folds these letters, but its word boundary is ASCII.
		"axioſx", "xKy(url)", strings.Repeat("x", 256) + " HTTPCLIENT",
	} {
		for _, quote := range []string{"'", "\""} {
			line := signal + " " + quote + "/api/v1" + quote
			if !httpClientRe.MatchString(line) || !httpClientLine(line) {
				t.Errorf("lost client signal %q", line)
			}
			if calls := httpCalls(line); len(calls) != 1 || calls[0].Path != "/api/v1" {
				t.Errorf("client line %q produced %#v", line, calls)
			}
		}
	}
	for _, line := range []string{"axioſ '/api/v1'", "Ky(url) '/api/v1'"} {
		if got, want := httpClientLine(line), httpClientRe.MatchString(line); got != want {
			t.Errorf("Unicode boundary changed for %q: got %v want %v", line, got, want)
		}
	}
	if calls := httpCallsWithConstants("fetch(endpoint)", map[string]string{"endpoint": "/api/v1"}); len(calls) != 1 || calls[0].Path != "/api/v1" {
		t.Errorf("unquoted endpoint produced %#v", calls)
	}
}

func TestFlowPrefilterMatchesReference(t *testing.T) {
	leftSides := []string{
		"x =", "x:=", "varname =", "var x = ", "const x: T = ", "x: foo[bar] := ",
		"x\t=\f", "let x=\n", "πx=", "\xffx=", "x:", "x==",
	}
	rightSides := []string{
		"", "alias", "obj.field", "arr[0]", "call()", "await call() || fallback()",
		"call()\n?? fallback()", "new Set()", "new Thing()", "[]", "[value]", "{}",
		"{key: value}", "123", "α", "\xff",
	}
	for _, left := range leftSides {
		for _, right := range rightSides {
			text := "pre\n" + left + right + ";\nreturn call()"
			facts := collectRelationFacts(text)
			for re := range relationFlowPatterns {
				got, want := facts.matches[re], re.FindAllStringSubmatchIndex(text, -1)
				if !reflect.DeepEqual(got, want) {
					t.Fatalf("pattern %s on %q: got %v want %v", re, text, got, want)
				}
			}
		}
	}
}

func BenchmarkHTTPClientSignal(b *testing.B) {
	text := strings.Repeat(`func (c *Repository) Save(item Item) error {
  rows, err := c.db.Find(item.ID)
  if err != nil { return fmt.Errorf("lookup: %w", err) }
  return c.update(rows)
}
`, 20) + "axios.get('/api/v1')"
	for _, tc := range []struct {
		name  string
		match func(string) bool
	}{{"regexp", httpClientRe.MatchString}, {"filtered", httpClientLine}} {
		b.Run(tc.name, func(b *testing.B) {
			b.ReportAllocs()
			b.SetBytes(int64(len(text)))
			for b.Loop() {
				for line := range strings.SplitSeq(text, "\n") {
					tc.match(line)
				}
			}
		})
	}
}
