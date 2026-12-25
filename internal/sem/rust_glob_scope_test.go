package sem

import (
	"strings"
	"testing"
)

// A Rust module-path call inside inline modules reaches the file's own
// module only when every enclosing inline module imports its parent with
// `use super::*;`, as the syntax tree records it (trail #3460).
func TestRustInlineModuleGlobScopeEndToEnd(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Cargo.toml", "[package]\nname = \"demo\"\n")
	writeFile(t, repo, "src/lib.rs", `pub(crate) mod child;
mod o1 {
    use super::*;
    mod r#inner {
        fn t1() {
            child::f1();
        }
    }
}
mod a1 {
    use super::*;
    mod a2 {
        use super::*;
        fn t2() {
            child::f1();
        }
    }
}
#[cfg(test)] mod tests { use super::*; fn t3() { child::f1(); } }
pub fn top() {
    child::f1();
}
`)
	writeFile(t, repo, "src/child.rs", "pub fn f1() {}\n")
	writeFile(t, repo, "src/other.rs", "pub fn f1() {}\n")

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	callsChild := func(caller string) bool {
		for _, r := range snapshot.Relations {
			if r.Type == "CALLS" && strings.HasSuffix(r.FromID, "src/lib.rs:function:"+caller) &&
				strings.HasSuffix(r.ToID, "src/child.rs:function:f1") {
				return true
			}
		}
		return false
	}
	if callsChild("t1") {
		t.Errorf("t1 in r#inner, which has no glob of its own, must not reach src/child.rs")
	}
	for _, caller := range []string{"t2", "t3", "top"} {
		if !callsChild(caller) {
			t.Errorf("%s: missing CALLS edge to src/child.rs f1", caller)
		}
	}
}

// A Java static import, explicit or on demand, reaches only methods whose
// modifiers declare them static (trail #3460).
func TestJavaStaticImportsReachOnlyStaticMethodsEndToEnd(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/p/One.java", "package p;\n\npublic class One {\n    public int run() {\n        return 1;\n    }\n}\n")
	writeFile(t, repo, "src/p/Two.java", "package p;\n\npublic class Two {\n    public static int run() {\n        return 2;\n    }\n}\n")
	writeFile(t, repo, "src/app/Stars.java", "package app;\n\nimport static p.One.*;\nimport static p.Two.*;\n\npublic class Stars {\n    public int go() {\n        return run();\n    }\n}\n")
	writeFile(t, repo, "src/app/Instance.java", "package app;\n\nimport static p.One.run;\n\npublic class Instance {\n    public int go() {\n        return run();\n    }\n}\n")

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	targets := func(caller string) []string {
		var out []string
		for _, r := range snapshot.Relations {
			if r.Type == "CALLS" && strings.HasSuffix(r.FromID, caller) && !strings.HasPrefix(r.ToID, "external:") {
				out = append(out, r.ToID)
			}
		}
		return out
	}
	if got := targets("src/app/Stars.java:method:Stars.go"); len(got) != 1 || !strings.HasSuffix(got[0], "src/p/Two.java:method:Two.run") {
		t.Errorf("Stars.go: want only Two.run, got %v", got)
	}
	if got := targets("src/app/Instance.java:method:Instance.go"); len(got) != 0 {
		t.Errorf("Instance.go: an instance method is not statically imported, got %v", got)
	}
}

// Java static imports outside the fail-safe boundary give no import edge:
// the call keeps the name-only edge it has without the import (trail #3460).
func TestJavaStaticImportsOutsideTheBoundaryKeepNameOnlyEndToEnd(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/a/Tools.java", "package a;\n\npublic class Tools {\n}\n")
	writeFile(t, repo, "src/b/Base.java", "package b;\n\npublic class Base {\n    public static int f() {\n        return 1;\n    }\n}\n")
	writeFile(t, repo, "src/b/Tools.java", "package b;\n\npublic class Tools extends Base {\n}\n")
	writeFile(t, repo, "src/u/U.java", "package u;\n\nimport static a.Tools.*;\nimport static b.Tools.*;\n\npublic class U {\n    public int r() {\n        return f();\n    }\n}\n")
	writeFile(t, repo, "src/p/K.kt", "package p\n\nclass K {\n    companion object Factory {\n        @JvmStatic fun create(): Int = 2\n    }\n}\n")
	writeFile(t, repo, "src/app/App.java", "package app;\n\nimport static p.K.create;\n\npublic class App {\n    public int go() {\n        return create();\n    }\n}\n")

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	edges := func(caller string) []string {
		var out []string
		for _, r := range snapshot.Relations {
			if r.Type == "CALLS" && strings.HasSuffix(r.FromID, caller) {
				out = append(out, r.ToID+" "+r.Resolution)
			}
		}
		return out
	}
	for caller, want := range map[string]string{
		"src/u/U.java:method:U.r":        "src/b/Base.java:method:Base.f name_only",
		"src/app/App.java:method:App.go": "src/p/K.kt:method:K.Factory.create name_only",
	} {
		got := edges(caller)
		if len(got) != 1 || !strings.HasSuffix(got[0], want) {
			t.Errorf("%s: want only %q, got %v", caller, want, got)
		}
	}
}
