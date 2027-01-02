package sem

import (
	"context"
	"fmt"
	"strings"
	"testing"
)

// Nested declarations keep the uncancelled input nontrivial.
func tf142r4GroovyBomb(n int) string {
	var sb strings.Builder
	for i := range n {
		fmt.Fprintf(&sb, "class C%d {\n  def m%d() { return %d }\n", i, i, i)
	}
	for range n {
		sb.WriteString("}\n")
	}
	return sb.String()
}

// Check cancelled requests against a live control on each input.
func TestTF142R4GrammarlessParsersObserveBudget(t *testing.T) {
	t.Parallel()
	cases := []struct {
		name    string
		path    string
		content string
	}{
		{"groovy", "Bomb.groovy", tf142r4GroovyBomb(200)},
		{"yaml", ".github/workflows/ci.yaml", "name: ci\njobs:\n  build:\n    runs-on: ubuntu-latest\n"},
		{"fallback-markdown", "README.md", "# Title\n\ntext\n\n## Section\n\nmore\n"},
		{"fallback-inventory", "notes.rst", "Notes\n=====\n\nbody\n"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			// An unbudgeted parse must be unchanged: this is the control.
			live, _, _ := fixtureParser{}.ParseWithStatus(tc.path, tc.content)
			if len(live) == 0 {
				t.Fatalf("fixture parses to nothing without a budget; the probe never armed")
			}
			ctx, cancel := context.WithCancel(context.Background())
			cancel() // the caller's budget has already expired
			got, _, status := fixtureParser{}.ParseWithStatusCtx(ctx, tc.path, tc.content)
			if len(got) != 0 {
				t.Fatalf("an expired budget must abandon the file, got %d entities (the parser never consulted ctx)", len(got))
			}
			if status.Code != "E_PARSE_TIMEOUT" {
				t.Fatalf("an abandoned parse must be reported as E_PARSE_TIMEOUT, got %q (%s)", status.Code, status.Detail)
			}
		})
	}
}
