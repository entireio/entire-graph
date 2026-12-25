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
