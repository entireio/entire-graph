package sem

import (
	"slices"
	"strings"
	"testing"
)

func rustModuleNames(mods []RustModule) []string {
	var names []string
	for _, mod := range mods {
		names = append(names, mod.Name)
	}
	return names
}

func TestRustMacroExpansionDepth(t *testing.T) {
	const src = `macro_rules! again { () => { mod step; again!(); }; }
again!();
mod after;`
	mods := InspectFileSyntax(t.Context(), "lib.rs", "Rust", strings.Split(src, "\n")).RustModules
	if len(mods) != 129 || mods[128].Name != "after" {
		t.Fatalf("want 128 expansions followed by the written module, got %d modules", len(mods))
	}
	for i, mod := range mods[:128] {
		if mod.Name != "step" {
			t.Fatalf("expansion %d: got %q, want step", i+1, mod.Name)
		}
	}
}

func TestRustMacroExpansionBudget(t *testing.T) {
	// The input, two forks and three leaves spend six minimum parse charges.
	// A private budget per sibling would also admit the fourth leaf.
	const src = `macro_rules! leaf { ($n:ident) => { mod $n; }; }
macro_rules! fork { ($a:ident, $b:ident) => { leaf!($a); leaf!($b); }; }
fork!(one, two);
fork!(three, four);
mod after;`
	r := syntaxReader{ctx: t.Context(), expansionBytes: 6 * 1024}
	var mods []RustModule
	r.expandedItems(src, syntaxScope{modules: &mods}, 0)
	names := rustModuleNames(mods)
	if r.expansionBytes != 0 || !slices.Equal(names, []string{"one", "two", "three", "after"}) {
		t.Fatalf("modules %v, remaining bytes %d", names, r.expansionBytes)
	}
}

func TestRustMacroArmSelection(t *testing.T) {
	for _, tc := range []struct{ name, pattern, arg, want string }{
		{"first match", "live", "live", "first"},
		{"different token", "other", "live", "fallback"},
		{"missing token", "live extra", "live", "fallback"},
		{"extra token", "", "live", "fallback"},
		{"literal cannot bind identifier", "$n:ident", "42", "fallback"},
		{"identifier cannot bind literal", "$n:literal", "live", "fallback"},
		{"unsupported fragment", "$n:expr", "live", ""},
		{"unsupported repetition", "$($n:ident)*", "live", ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			lines := []string{
				"macro_rules! pick {",
				"    (" + tc.pattern + ") => { mod first; };",
				"    ($other:tt) => { mod fallback; };",
				"}",
				"pick!(" + tc.arg + ");",
				"mod after;",
			}
			mods := InspectFileSyntax(t.Context(), "lib.rs", "Rust", lines).RustModules
			want := []string{"after"}
			if tc.want != "" {
				want = []string{tc.want, "after"}
			}
			if names := rustModuleNames(mods); !slices.Equal(names, want) {
				t.Fatalf("got %v, want %v", names, want)
			}
		})
	}
}
