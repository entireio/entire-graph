package cli

import (
	"encoding/json"
	"strings"
	"testing"
)

// The C# and Rust import scope chain, end to end: files on disk, a git
// repository, and the same `edges` command and companion the CLI runs. The
// unit tests in rust/graph-core/src/edges/import_forms.rs exercise the
// engine in-process; these check what the shipped pipeline emits.

type scopeEdge struct {
	kind, from, to string
	// want: the edge exists and is import_resolved. Otherwise no
	// import_resolved edge may exist between the two (a name-only fallback
	// is allowed).
	want bool
}

func importResolvedEdges(t *testing.T, files map[string]string) []map[string]any {
	t.Helper()
	repo := newRiskScopeRepo(t, files)
	out, err := runCLIInRepo(t, repo, "edges", "--format", "ndjson", "--profile", "full")
	if err != nil {
		t.Fatalf("edges: %v\n%s", err, out)
	}
	var rows []map[string]any
	for _, line := range strings.Split(out, "\n") {
		var row map[string]any
		if json.Unmarshal([]byte(line), &row) != nil || row["record_type"] != "relation" {
			continue
		}
		rows = append(rows, row)
	}
	return rows
}

func checkScopeEdges(t *testing.T, files map[string]string, cases []scopeEdge) {
	t.Helper()
	rows := importResolvedEdges(t, files)
	for _, c := range cases {
		found := false
		for _, r := range rows {
			from, _ := r["from_id"].(string)
			to, _ := r["to_id"].(string)
			if r["type"] == c.kind && strings.HasSuffix(from, c.from) && strings.HasSuffix(to, c.to) && r["resolution"] == "import_resolved" {
				found = true
			}
		}
		if found != c.want {
			t.Errorf("%s %s -> %s: import_resolved edge present = %v, want %v", c.kind, c.from, c.to, found, c.want)
		}
	}
}

const csharpLogger = "namespace N { public static class Logger { public static void Write() {} } }\n"

// Reproduction of 01MAMYG856ST: the indexing pipeline attaches a partial
// member to one canonical part, so a member of another part must still hide
// the static import.
func TestCSharpEnclosingPartialMemberHidesStaticImportEndToEnd(t *testing.T) {
	checkScopeEdges(t, map[string]string{
		"A.cs": "using static N.Logger;\nnamespace App { public partial class Outer { class Inner { void Run() { Write(); } } } }\n",
		"P.cs": "namespace App { public partial class Outer { static void Write() {} } }\n",
		"L.cs": csharpLogger,
	}, []scopeEdge{{"CALLS", "method:Inner.Run", "L.cs:method:Logger.Write", false}})
}

func TestCSharpScopeChainShadowsStaticImportEndToEnd(t *testing.T) {
	user := `using static N.Logger;
namespace App {
  public partial class Outer {
    class Inner { void Run() { Write(); } }
  }
  public class C : Base {
    void Inherited() { Write(); }
  }
  public class D {
    void Write(int x) {}
    void Member() { Write(); }
    void Local() { System.Action Write = () => {}; Write(); }
    void Parameter(System.Action Write) { Write(); }
    void Nested() { void Write() {} Write(); }
  }
  public class F {
    System.Action Write;
    void Field() { Write(); }
  }
}
`
	var cases []scopeEdge
	for _, from := range []string{"method:Inner.Run", "method:C.Inherited", "method:D.Member", "method:D.Local", "method:D.Parameter", "method:D.Nested", "method:F.Field"} {
		cases = append(cases, scopeEdge{"CALLS", from, "L.cs:method:Logger.Write", false})
	}
	cases = append(cases, scopeEdge{"CALLS", "method:E.Control", "L.cs:method:Logger.Write", true})
	checkScopeEdges(t, map[string]string{
		"A.cs": user,
		"E.cs": "using static N.Logger;\nnamespace App { public class E { void Control() { Write(); } } }\n",
		"L.cs": csharpLogger,
		"B.cs": "namespace App { public class Base { protected void Write() {} } }\n",
		"P.cs": "namespace App { public partial class Outer { void Write() {} } }\n",
	}, cases)
}

func TestCSharpScopeChainShadowsAliasEndToEnd(t *testing.T) {
	widget := "namespace Acme.Util { public class Widget { public void Spin() {} } }\n"
	checkScopeEdges(t, map[string]string{
		"A.cs": `using W = Acme.Util.Widget;
namespace Acme.App {
  public class User {
    public void Local() { System.Action W = () => {}; W(); }
    public void Make() { var w = new W(); }
  }
  public class Gen<W> where W : new() { void Make() { var t = new W(); } }
}
`,
		"B.cs": widget,
	}, []scopeEdge{
		{"CONSTRUCTS", "method:User.Local", "B.cs:class:Widget", false},
		{"CONSTRUCTS", "method:Gen.Make", "B.cs:class:Widget", false},
		{"CONSTRUCTS", "method:User.Make", "B.cs:class:Widget", true},
	})
}

const rustCargo = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n"
const rustWrap = "pub struct Wrapper;\nimpl Wrapper { pub fn build() -> Self { Wrapper } }\n"

// Reproduction of 01MAMYG84V8X and the rest of the Rust chain.
func TestRustScopeChainShadowsImportedHeadEndToEnd(t *testing.T) {
	lib := `mod wrap;
mod control;
use crate::wrap::Wrapper;
fn nested_item() {
    struct Wrapper;
    impl Wrapper { fn build() -> Self { Wrapper } }
    Wrapper::build();
}
fn generic<Wrapper: Default>() { Wrapper::build(); }
pub struct Holder<T>(T);
impl<Wrapper> Holder<Wrapper> { fn impl_generic() { Wrapper::build(); } }
mod inner {
    struct Wrapper;
    fn in_module() { Wrapper::build(); }
}
`
	var cases []scopeEdge
	for _, from := range []string{"function:nested_item", "function:generic", "method:Holder.impl_generic", "function:in_module"} {
		cases = append(cases, scopeEdge{"CALLS", from, "src/wrap.rs:method:Wrapper.build", false})
	}
	cases = append(cases, scopeEdge{"CALLS", "function:control", "src/wrap.rs:method:Wrapper.build", true})
	checkScopeEdges(t, map[string]string{
		"Cargo.toml":     rustCargo,
		"src/lib.rs":     lib,
		"src/control.rs": "use crate::wrap::Wrapper;\nfn control() { Wrapper::build(); }\n",
		"src/wrap.rs":    rustWrap,
	}, cases)
}

// A path head lives in the type namespace: locals, parameters and a
// block-level use keep the import-resolved edge.
func TestRustScopeChainKeepsValueNamespaceEndToEnd(t *testing.T) {
	lib := `mod jobs;
mod wrap;
use crate::jobs as j;
fn local() { let j = 1; j::start(); }
fn parameter(j: u32) { j::start(); }
fn block_use() {
    use crate::wrap::Wrapper;
    Wrapper::build();
}
fn control() { j::start(); }
`
	checkScopeEdges(t, map[string]string{
		"Cargo.toml":   rustCargo,
		"src/lib.rs":   lib,
		"src/jobs.rs":  "pub fn start() {}\n",
		"src/wrap.rs":  rustWrap,
		"src/other.rs": "pub fn start() {}\n",
	}, []scopeEdge{
		{"CALLS", "function:local", "src/jobs.rs:function:start", true},
		{"CALLS", "function:parameter", "src/jobs.rs:function:start", true},
		{"CALLS", "function:control", "src/jobs.rs:function:start", true},
		{"CALLS", "function:block_use", "src/wrap.rs:method:Wrapper.build", true},
	})
}

// Members with no member symbol (events, constants, delegates, nested
// types), declared in another file's partial part of the enclosing type or
// in a base type in another file, still hide a static import's member.
func TestCSharpNonSymbolMembersHideStaticImportEndToEnd(t *testing.T) {
	kinds := map[string]string{
		"Event":    "static event System.Action Write;",
		"Const":    "const int Write = 1;",
		"Delegate": "delegate void Write();",
		"Nested":   "class Write {}",
	}
	files := map[string]string{"L.cs": csharpLogger}
	var cases []scopeEdge
	user := "using static N.Logger;\nnamespace App {\n"
	for kind, member := range kinds {
		// Partial part in another file.
		user += "  public partial class Part" + kind + " { class Inner" + kind + " { void Run() { Write(); } } }\n"
		files["Part"+kind+".cs"] = "namespace App { public partial class Part" + kind + " { " + member + " } }\n"
		cases = append(cases, scopeEdge{"CALLS", "method:Inner" + kind + ".Run", "L.cs:method:Logger.Write", false})
		// Inherited from a base in another file.
		user += "  public class Derived" + kind + " : Base" + kind + " { void Go() { Write(); } }\n"
		files["Base"+kind+".cs"] = "namespace App { public class Base" + kind + " { " + member + " } }\n"
		cases = append(cases, scopeEdge{"CALLS", "method:Derived" + kind + ".Go", "L.cs:method:Logger.Write", false})
	}
	files["A.cs"] = user + "}\n"
	files["E.cs"] = "using static N.Logger;\nnamespace App { public class E { void Control() { Write(); } } }\n"
	cases = append(cases, scopeEdge{"CALLS", "method:E.Control", "L.cs:method:Logger.Write", true})
	checkScopeEdges(t, files, cases)
}
