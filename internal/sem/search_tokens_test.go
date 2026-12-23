package sem

import (
	"math/rand"
	"reflect"
	"strings"
	"testing"
)

// Before the ASCII fast path the rune splitter handled every spelling.
func referenceSearchVariants(raw string) []string {
	raw = strings.Trim(raw, "./:-")
	if raw == "" {
		return nil
	}
	return searchUnicodeTokenVariants(raw)
}

func referenceSearchCounts(text string, q searchQuery) (map[string]int, int) {
	counts := map[string]int{}
	length := 0
	for _, raw := range searchSourceWordPattern.FindAllString(text, -1) {
		whole := referenceSearchVariants(raw)
		ordinary := whole
		if !asciiString(raw) {
			ordinary = nil
			for _, fragment := range searchWordPattern.FindAllString(raw, -1) {
				ordinary = append(ordinary, referenceSearchVariants(fragment)...)
			}
			ordinary = appendUnique(ordinary, whole...)
		}
		for _, token := range ordinary {
			if len(token) < 2 {
				continue
			}
			length++
			if q.termSet[token] && !q.inferredAbbreviations[token] {
				counts[token]++
			}
		}
		countSearchAliases(counts, q, whole)
	}
	return counts, length
}

func TestSearchTokensMatchRuneAndRegexpReference(t *testing.T) {
	q := buildSearchQuery("authentication repository integer database read URL HTTP service config")
	check := func(text string) {
		t.Helper()
		if got, want := searchTokenVariants(text), referenceSearchVariants(text); !reflect.DeepEqual(got, want) {
			t.Fatalf("variants of %q: got %q want %q", text, got, want)
		}
		words := searchSourceWordPattern.FindAllString(text, -1)
		n := 0
		for word, tokens := range searchSourceTokens(text) {
			if n >= len(words) || word != words[n] || !reflect.DeepEqual(tokens, referenceSearchVariants(word)) {
				t.Fatalf("word %d in %q: got %q %q, want words %q", n, text, word, tokens, words)
			}
			n++
		}
		if n != len(words) {
			t.Fatalf("words in %q: got %d want %d", text, n, len(words))
		}
		counts, length := searchTermCounts(text, q)
		want, size := referenceSearchCounts(text, q)
		if length != size || !reflect.DeepEqual(counts, want) {
			t.Fatalf("counts in %q: got %v/%d, want %v/%d", text, counts, length, want, size)
		}
	}
	for _, s := range []string{"", "_./:-", "aHTTP", "getIDs", "aHTTP2", "readURL_ID", "XMLHTTPRequest.URLs2ID", "Ky.İD.Ⅵ.πint²repo auth_Auth AUTH DB", "bad\xffUTF\x80repo", "foo.FooFoo.barBaz", "C++ C# path/to/x.α", "d.cc.NewServiceConfig", strings.Repeat("authRepo_DB.config/", 100)} {
		check(s)
	}
	rng := rand.New(rand.NewSource(42))
	alphabet := []byte("abBcsSXZY2_+:-./#\t\n?!\x00\xff")
	for range 2000 {
		b := make([]byte, rng.Intn(80))
		for i := range b {
			b[i] = alphabet[rng.Intn(len(alphabet))]
		}
		check(string(b))
	}
}

func BenchmarkSearchSourceTermCounts(b *testing.B) {
	q := buildSearchQuery("authentication repository integer database read URL HTTP service config")
	text := strings.Repeat("func (c *HTTPClient) readURL_ID(repo *Repository, config auth.Config) error {\n  service := c.NewServiceConfig(repo, config)\n  return service.SaveToDB()\n}\n", 20)
	for _, tc := range []struct {
		name  string
		count func(string, searchQuery) (map[string]int, int)
	}{{"reference", referenceSearchCounts}, {"stream", searchTermCounts}} {
		b.Run(tc.name, func(b *testing.B) {
			b.ReportAllocs()
			b.SetBytes(int64(len(text)))
			for b.Loop() {
				tc.count(text, q)
			}
		})
	}
}
