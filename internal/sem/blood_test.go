package sem

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestBloodCapabilitiesAndProfiles(t *testing.T) {
	repo := t.TempDir()
	data, err := os.ReadFile(filepath.Join("testdata", "langmatrix", "blood", "ledger.blood"))
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, repo, "ledger.blood", string(data))

	// Identity revision file must exist for Blood.
	revPath := filepath.Join("..", "identity", "revisions", "languages", "blood")
	if _, err := os.Stat(revPath); err != nil {
		t.Fatalf("missing Blood identity revision file %s: %v", revPath, err)
	}

	for _, engine := range []string{"", "go", "rust"} {
		t.Run("engine="+engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			caps := Capabilities()
			wantTier := "inventory-only"
			wantRels := []string{"CONTAINS", "DEFINES"}
			if engine != "go" {
				wantTier = "semantic"
				wantRels = []string{
					"CALLS", "CONFIGURES", "CONSTRUCTS", "CONTAINS", "DEFINES",
					"IMPLEMENTS", "IMPORTS", "OVERRIDES", "PARAM_TYPE",
					"RESOURCE_DEPENDS_ON", "RETURNS_TYPE", "TESTS", "USES_TYPE",
				}
			}
			if got := caps.RelationSupportByLanguage["Blood"]; !slices.Equal(got, wantRels) {
				t.Fatalf("Blood capability relations mismatch:\n got: %v\nwant: %v", got, wantRels)
			}
			if engine != "go" {
				if !slices.Contains(caps.SemanticLanguages, "Blood") {
					t.Fatalf("expected Blood in semantic_languages, got %v", caps.SemanticLanguages)
				}
			} else if slices.Contains(caps.SemanticLanguages, "Blood") {
				t.Fatalf("expected Blood NOT in Go semantic_languages")
			}

			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
				if err != nil {
					t.Fatalf("%s: %v", profile, err)
				}
				if got := snap.Header.LanguageTiers["Blood"]; got != wantTier {
					t.Fatalf("%s: tier = %q, want %q", profile, got, wantTier)
				}
				if engine == "go" {
					if len(snap.Symbols) != 1 || snap.Symbols[0].Kind != "document" {
						t.Fatalf("%s: Go engine expected 1 document symbol, got %v", profile, snap.Symbols)
					}
					continue
				}
				var hasFastTests, hasCoveringTests, hasFullType bool
				for _, r := range snap.Relations {
					if r.Type == "TESTS" {
						if r.TargetKind == "file" {
							hasFastTests = true
						}
						if r.TargetKind == "symbol" {
							hasCoveringTests = true
						}
					}
					if r.Type == "PARAM_TYPE" || r.Type == "RETURNS_TYPE" || r.Type == "IMPLEMENTS" || r.Type == "CONSTRUCTS" {
						hasFullType = true
					}
				}
				switch profile {
				case ProfileSyntaxOnly:
					if hasFastTests || hasCoveringTests || hasFullType {
						t.Fatalf("syntax-only emitted unexpected semantic edges")
					}
				case ProfileFast:
					if !hasFastTests {
						t.Fatalf("fast profile missing self-file TESTS test_scope marker")
					}
					if hasCoveringTests {
						t.Fatalf("fast profile must NOT emit symbol-to-symbol covering TESTS edges")
					}
					if hasFullType {
						t.Fatalf("fast profile must NOT emit full-only type/impl/construct edges")
					}
				case ProfileFull:
					if !hasFastTests || !hasCoveringTests || !hasFullType {
						t.Fatalf("full profile missing expected edges: marker=%v covering=%v fullType=%v", hasFastTests, hasCoveringTests, hasFullType)
					}
				}
			}
		})
	}
}

func TestBloodResolveRulesPositiveAndNegative(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("semantic Blood requires the Rust companion")
	}
	repo := t.TempDir()

	// Multi-package workspace where pkg_a and pkg_b BOTH have name "blood"
	// (keyed by directory path, not name). Dependency chain: pkg_a -> pkg_b -> pkg_c.
	writeFile(t, repo, "workspace.blood", `Workspace { members: ["std", "pkg_a", "pkg_b", "pkg_c", "pkg_test_only"] }`)
	writeFile(t, repo, "std/package.blood", `Package { name: "std", deps: [] }`)
	writeFile(t, repo, "std/core.blood", `
namespace std.bytes
struct Bytes {
    len: u64,
}

namespace std
pub struct std.bytes.Buf {
    len: u64,
}
pub fn std.bytes.Buf.new() -> std.bytes.Buf {
    std.bytes.Buf { len: 0 }
}

namespace std.mem
@prelude
service Arena {
    fn alloc(n: usize) -> usize;
}

namespace std.option
enum Option<T> {
    Some(T),
    None,
}

namespace std.bytes
fn byte_len(b: [u8]) -> usize { 0 }

namespace std.slice
fn slice_len<T>(s: [T]) -> usize { 0 }

namespace std.boxed
struct Box<T> {
    inner: T,
}
fn Box.is_empty<T>(self: Box<T>) -> bool { false }

namespace std.cmp
trait Eq {
    fn eq(self: Self, other: Self) -> bool;
}

namespace std.text
fn str_len(s: str) -> usize { 0 }

namespace std.internal
fn std_uses_app() -> i32 {
    app.secret_app_fn()
}
`)
	writeFile(t, repo, "pkg_test_only/package.blood", `Package { name: "harness", deps: [] }`)
	writeFile(t, repo, "pkg_test_only/lib.blood", `
namespace harness
fn fixture_val() -> i32 { 42 }
`)
	writeFile(t, repo, "pkg_c/package.blood", `Package { name: "c", deps: [] }`)
	writeFile(t, repo, "pkg_c/lib.blood", `
namespace c
struct Token {
    val: i32,
}
fn Token.read(self: Token) -> i32 { self.val }
fn secret_free() -> i32 { 7 }
`)
	writeFile(t, repo, "pkg_b/package.blood", `
Package {
    name: "blood",
    deps: [Dep { name: "c", source: .Path { path: "../pkg_c" } }],
}
`)
	writeFile(t, repo, "pkg_b/lib.blood", `
namespace b
fn make_token() -> c.Token { c.Token { val: 1 } }
`)
	writeFile(t, repo, "pkg_a/package.blood", `
Package {
    name: "blood",
    deps: [Dep { name: "b", source: .Path { path: "../pkg_b" } }],
    test_deps: [Dep { name: "harness", source: .Path { path: "../pkg_test_only" } }],
}
`)
	writeFile(t, repo, "pkg_a/helpers.blood", `
namespace app
priv fn sib_priv() -> i32 { 1 }
priv fn Widget.priv_m(self: Widget) -> i32 { 2 }
struct Widget {
    run: fn() -> i32,
}
fn Widget.pub_m(self: Widget) -> i32 { 3 }
fn bare_free(w: Widget) -> i32 { 4 }

trait Alpha { fn clash(self: Self) -> i32; }
trait Beta { fn clash(self: Self) -> i32; }
impl Alpha for Widget { fn clash(self: Self) -> i32 { 10 } }
impl Beta for Widget { fn clash(self: Self) -> i32 { 20 } }

trait SingleOp { fn op(self: Self) -> i32; }

enum Err {
    NotFound,
    BadInput,
}

service Db { fn query() -> i32; }
service Cache { fn get() -> i32; }
layer MemDb: Db { fn query() -> i32 { 1 } }
layer FullLayer: Db, Cache {
    fn query() -> i32 { 2 }
    fn get() -> i32 { 3 }
}
bundle CoreEnv = { MemDb, FullLayer }
service Config default MemDb { fn query() -> i32; }

fn secret_app_fn() -> i32 { 9 }
`)
	writeFile(t, repo, "pkg_a/main.blood", `
namespace app

struct Inner { val: i32 }
fn Inner.inner_only(self: Inner) -> i32 { self.val }

fn prod_caller(w: Widget, v: view Widget, bx: Box<Inner>, bs: [u8], xs: [i32]) -> i32 needs { CoreEnv, Arena } fails { Err } {
    // Positive: direct dep call.
    let t = b.make_token()
    // Negative: undeclared transitive free fn in pkg_c.
    let _ = c.secret_free()
    // Positive: transitive receiver-home dot-method call.
    let _ = t.read()
    // Negative: sibling-file qualified priv.
    let _ = app.sib_priv()
    // Negative: cross-file priv companion method.
    let _ = w.priv_m()
    // Positive: same-pkg bare priv works.
    let _ = sib_priv()
    // Positive: view peeling reaches Widget.pub_m.
    let _ = v.pub_m()
    // Negative: Box<T> stays nominal (no auto-deref to Inner.inner_only).
    let _ = bx.inner_only()
    // Positive: Box<T> own method.
    let _ = bx.is_empty()
    // Positive: [u8] -> std.bytes, [i32] -> std.slice.
    let _ = bs.byte_len()
    let _ = xs.slice_len()
    // Negative: no UFCS (w.bare_free() must NOT call bare_free).
    let _ = w.bare_free()
    // Negative: parenthesized field call.
    let _ = (w.run)()
    // Negative: ambiguous trait method tie.
    let _ = w.clash()
    // Negative: test_deps not visible in production fn.
    let _ = harness.fixture_val()
    // Positive: S = L provide exposes ONLY Db, NOT Cache.
    provide { Db = FullLayer } {
        let _ = std.bytes.Buf.new()
        let _ = std.bytes.Buf.new()
        0
    }
}

fn generic_bound<T: SingleOp>(x: T) -> i32 {
    x.op()
}

fn implicit_variant_ok(e: Err) -> i32 {
    match e {
        .NotFound => 1,
        .BadInput => 2,
    }
}

fn implicit_variant_untyped() -> i32 {
    let x = .NotFound
    0
}

test "can see test_deps" {
    let _ = harness.fixture_val()
}

namespace app.second

fn in_second_ns() -> i32 { 0 }
`)
	// Parse-error file must emit E_PARSE_ERROR while surviving valid decls.
	writeFile(t, repo, "pkg_a/broken.blood", "namespace app\nfn survives() -> i32 { 1 }\nfn broken( {\n")

	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}

	// Partial failure for broken.blood.
	var sawParseErr bool
	for _, pf := range snap.Header.PartialFailures {
		if pf.FilePath == "pkg_a/broken.blood" && pf.Code == "E_PARSE_ERROR" {
			sawParseErr = true
		}
	}
	if !sawParseErr {
		t.Fatalf("expected E_PARSE_ERROR partial failure for pkg_a/broken.blood, got %v", snap.Header.PartialFailures)
	}

	symByID := map[string]SymbolRecord{}
	fileByID := map[string]string{}
	for _, f := range snap.Files {
		fileByID[f.ID] = f.Path
	}
	for _, s := range snap.Symbols {
		symByID[s.ID] = s
	}

	symLabel := func(id string) string {
		if s, ok := symByID[id]; ok {
			if s.QualifiedName != "" {
				return s.QualifiedName
			}
			return s.Name
		}
		return fileByID[id]
	}
	hasEdge := func(fromSub, relType, toSub string) bool {
		for _, r := range snap.Relations {
			if r.Type != relType {
				continue
			}
			f := symLabel(r.FromID)
			to := symLabel(r.ToID)
			if strings.Contains(f, fromSub) && strings.Contains(to, toSub) {
				return true
			}
		}
		return false
	}

	// Manifest imports.
	if !hasEdge("workspace.blood", "IMPORTS", "pkg_a/package.blood") {
		t.Errorf("missing workspace -> pkg_a IMPORTS")
	}
	if !hasEdge("pkg_a/package.blood", "IMPORTS", "pkg_b/package.blood") {
		t.Errorf("missing pkg_a -> pkg_b IMPORTS")
	}

	// Regression: `namespace std; pub fn std.bytes.Buf.new()` must not double `std.std`,
	// and repeated calls must accumulate evidence entries.
	var bufCallEvCount int
	for _, r := range snap.Relations {
		if r.Type == "CALLS" && strings.Contains(symLabel(r.FromID), "prod_caller") && strings.Contains(symLabel(r.ToID), "Buf.new") {
			bufCallEvCount = len(r.Evidence)
		}
	}
	if bufCallEvCount != 2 {
		t.Errorf("expected prod_caller -> std.bytes.Buf.new with 2 evidence items, got %d", bufCallEvCount)
	}

	// Positive controls.
	for _, tc := range [][3]string{
		{"prod_caller", "CALLS", "make_token"},
		{"prod_caller", "CALLS", "Token.read"},
		{"prod_caller", "CALLS", "sib_priv"},
		{"prod_caller", "CALLS", "Widget.pub_m"},
		{"prod_caller", "CALLS", "Box.is_empty"},
		{"prod_caller", "CALLS", "byte_len"},
		{"prod_caller", "CALLS", "slice_len"},
		{"prod_caller", "RESOURCE_DEPENDS_ON", "Db"},
		{"prod_caller", "RESOURCE_DEPENDS_ON", "Cache"},
		{"prod_caller", "RESOURCE_DEPENDS_ON", "Arena"},
		{"prod_caller", "CONFIGURES", "Db"},
		{"prod_caller", "USES_TYPE", "Err"},
		{"MemDb", "IMPLEMENTS", "Config"},
		{"generic_bound", "CALLS", "op"},
		{"implicit_variant_ok", "USES_TYPE", "NotFound"},
		{"can see test_deps", "CALLS", "fixture_val"},
	} {
		if !hasEdge(tc[0], tc[1], tc[2]) {
			t.Errorf("missing expected edge: %s -%s-> %s", tc[0], tc[1], tc[2])
		}
	}

	// Negative controls.
	for _, tc := range [][3]string{
		{"std_uses_app", "CALLS", "secret_app_fn"},
		{"prod_caller", "CALLS", "secret_free"},
		{"prod_caller", "CALLS", "priv_m"},
		{"prod_caller", "CALLS", "inner_only"},
		{"prod_caller", "CALLS", "bare_free"},
		{"prod_caller", "CALLS", "clash"},
		{"prod_caller", "CALLS", "fixture_val"},
		{"prod_caller", "CONFIGURES", "Cache"},
		{"implicit_variant_untyped", "USES_TYPE", "NotFound"},
	} {
		if hasEdge(tc[0], tc[1], tc[2]) {
			t.Errorf("unexpected forbidden edge: %s -%s-> %s", tc[0], tc[1], tc[2])
		}
	}

	// Surviving decl from broken.blood.
	var sawSurvives bool
	for _, s := range snap.Symbols {
		if s.FilePath == "pkg_a/broken.blood" && s.Name == "survives" {
			sawSurvives = true
		}
	}
	if !sawSurvives {
		t.Errorf("expected survives symbol from pkg_a/broken.blood")
	}

	// Check evidence kind on fails_clause.
	var sawFailsEvidence bool
	for _, r := range snap.Relations {
		if r.Type == "USES_TYPE" && symByID[r.FromID].Name == "prod_caller" && symByID[r.ToID].Name == "Err" {
			for _, ev := range r.Evidence {
				if ev.Kind == "fails_clause" {
					sawFailsEvidence = true
				}
			}
		}
	}
	if !sawFailsEvidence {
		t.Errorf("expected fails_clause evidence on prod_caller -> Err")
	}
}
