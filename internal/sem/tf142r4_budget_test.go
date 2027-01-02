package sem

import (
	"context"
	"fmt"
	"strings"
	"testing"
)

// Round four. Two more code paths that ran to completion with nothing able to
// stop them: the parsers that never reach tree-sitter (so the walk's predicate
// never covered them) and the whole-repository producers inside forEachRelation
// (which materialize their entire result before the caller's per-record guard
// can run).
//
// Every test here is DETERMINISTIC: the stop predicate is flipped by the test,
// not by a clock, and the assertions are on work performed, not on elapsed time.
// Elapsed time is not a property a shared CI runner can be asked to meet.

// tf142r4GroovyBomb is Groovy whose declarations nest, so every enclosing class
// entity spans the rest of the file and the body-hash pass joins those lines
// once per entity: superlinear in file length, in plain Go, previously with no
// way to interrupt it.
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

// TestTF142R4GrammarlessParsersObserveBudget reproduces the finding at
// parser.go:203. ParseWithStatusCtx built its stop predicate BELOW three return
// paths that never reach tree-sitter -- the dedicated Groovy parser, YAML's own
// entity extraction, and every grammar-less fallback -- so a caller whose budget
// had already expired still paid for the whole file parse, and
// processProviderFile then discarded the result anyway.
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
