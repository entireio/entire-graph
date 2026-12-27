package cli

import (
	"bytes"
	"encoding/json"
	"path/filepath"
	"sort"
	"testing"
)

// TestImpactBindingsAgreeAcrossJavaScriptGrammars writes the same source as
// .js, .jsx, .ts and .tsx, each parsed by its own grammar (JSX by the TSX
// one), and runs impact on the module constant. Every binding kind the
// scope table knows must hide the constant alike under all four, and the
// plain reader beside it must read it alike.
func TestImpactBindingsAgreeAcrossJavaScriptGrammars(t *testing.T) {
	t.Parallel()
	cases := []struct {
		name    string
		source  string
		tsOnly  bool
		readers []string
	}{
		{name: "class expression", source: "export const C = class LIMIT {\n  m() { return LIMIT; }\n};\n"},
		{name: "class declaration", source: "export function k() {\n  class LIMIT {}\n  return LIMIT;\n}\n"},
		{name: "function expression", source: "export const F = function LIMIT() {\n  return LIMIT;\n};\n"},
		{name: "function declaration", source: "export function k() {\n  function LIMIT() {}\n  return LIMIT;\n}\n"},
		{name: "catch parameter", source: "export function k() {\n  try { k(); } catch (LIMIT) { return LIMIT; }\n}\n"},
		{name: "destructuring", source: "export function k(o) {\n  const { a: { LIMIT } } = o;\n  return LIMIT;\n}\n"},
		{name: "array destructuring", source: "export function k(o) {\n  const [LIMIT] = o;\n  return LIMIT;\n}\n"},
		{name: "parameter", source: "export function k(LIMIT) {\n  return LIMIT;\n}\n"},
		{name: "arrow parameter", source: "export const K = (LIMIT) => LIMIT;\n"},
		{name: "let loop", source: "export function k(xs) {\n  for (let LIMIT of xs) { return LIMIT; }\n}\n"},
		{name: "var loop", source: "export function k(xs) {\n  for (var LIMIT of xs) {}\n  return LIMIT;\n}\n"},
		{name: "enum", source: "export function k() {\n  enum LIMIT { A }\n  return LIMIT;\n}\n", tsOnly: true},
		{name: "namespace", source: "export namespace NS {\n  const LIMIT = 2;\n  export function k() { return LIMIT; }\n}\n", tsOnly: true},
		{name: "type-only import", source: "import type { LIMIT as Other } from './other';\nexport function k(x: Other) {\n  return x;\n}\n", tsOnly: true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			extensions := []string{".js", ".jsx", ".ts", ".tsx"}
			if tc.tsOnly {
				extensions = []string{".ts", ".tsx"}
			}
			// The plain reader is the control: it reads the constant under
			// every grammar.
			want := []string{"plain"}
			for _, ext := range extensions {
				source := "export const LIMIT = 1;\n\n" + tc.source + "\nexport function plain() { return LIMIT; }\n"
				repo := filepath.Join(t.TempDir(), "repo")
				write(t, repo, "values"+ext, source)
				write(t, repo, "other.ts", "export type LIMIT = number;\n")
				git(t, repo, "init", "-q")
				git(t, repo, "config", "user.name", "Fixture Test")
				git(t, repo, "config", "user.email", "fixture@example.invalid")
				git(t, repo, "add", ".")
				git(t, repo, "commit", "-qm", "fixture")
				var out bytes.Buffer
				err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "impact-test", Stdout: &out},
					[]string{"impact", "--symbol", "LIMIT", "--file", "values" + ext, "--kind", "variable", "--format", "json", "--no-cache"})
				var got impactResponse
				if err != nil || json.Unmarshal(out.Bytes(), &got) != nil || got.Focus == nil {
					t.Fatalf("%s: impact: %v\n%s", ext, err, out.String())
				}
				var readers []string
				if got.Readers != nil {
					for _, entry := range got.Readers.Entries {
						readers = append(readers, entry.Endpoint.QualifiedName)
					}
				}
				sort.Strings(readers)
				if len(readers) != len(want) || readers[0] != want[0] {
					t.Errorf("%s: readers %v, want %v", ext, readers, want)
				}
			}
		})
	}
}

// TestImpactListsCallersThroughAConstAlias runs impact on a function that
// every caller reaches only through a top-level `const` alias: exported
// directly, through an export clause, as a default export and in a chain,
// in the same file and through an import.
func TestImpactListsCallersThroughAConstAlias(t *testing.T) {
	t.Parallel()
	repo := filepath.Join(t.TempDir(), "repo")
	write(t, repo, "base.ts", "export function baseRun(): number {\n  return 1;\n}\n")
	write(t, repo, "alias.ts", "import { baseRun } from \"./base\";\n"+
		"export const run = baseRun;\n"+
		"const runLocal = baseRun;\nexport { runLocal };\n"+
		"const runTwice = run;\nexport default runTwice;\n"+
		"export function sameFile(): void {\n  run();\n}\n")
	write(t, repo, "use.ts", "import runTwice, { run, runLocal } from \"./alias\";\n"+
		"export function callRun(): void {\n  run();\n}\n"+
		"export function callLocal(): void {\n  runLocal();\n}\n"+
		"export function callChain(): void {\n  runTwice();\n}\n")
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Fixture Test")
	git(t, repo, "config", "user.email", "fixture@example.invalid")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	var out bytes.Buffer
	err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "impact-test", Stdout: &out},
		[]string{"impact", "--symbol", "baseRun", "--file", "base.ts", "--format", "json", "--no-cache"})
	var got impactResponse
	if err != nil || json.Unmarshal(out.Bytes(), &got) != nil || got.Focus == nil {
		t.Fatalf("impact: %v\n%s", err, out.String())
	}
	var callers []string
	for _, entry := range got.Callers.Entries {
		callers = append(callers, entry.Endpoint.QualifiedName)
	}
	sort.Strings(callers)
	want := []string{"callChain", "callLocal", "callRun", "sameFile"}
	if len(callers) != len(want) {
		t.Fatalf("callers %v, want %v", callers, want)
	}
	for i := range want {
		if callers[i] != want[i] {
			t.Fatalf("callers %v, want %v", callers, want)
		}
	}
}
