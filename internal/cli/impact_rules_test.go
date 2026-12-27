package cli

import (
	"path/filepath"
	"testing"
)

// TestImpactFollowsLookupRules runs impact end to end over the
// testdata/impact-rules fixtures for two rules.
//
// A constant read gets an edge only when its owner is decided directly: an
// explicit `Owner.NAME` or `Owner::NAME` that Owner declares, an import, or
// a bare name (or `self::NAME`) that the innermost enclosing type declares
// itself. An outer, inherited or diamond-reached constant is not resolved:
// no edge.
//
// A name in a field type, decorator, annotation, attribute or constant read
// resolves through the file's imports first: an alias names the imported declaration, never a local one of the
// alias's spelling, and a default or namespace import names its module's
// member.
func TestImpactFollowsLookupRules(t *testing.T) {
	t.Parallel()
	runImpactCases(t, "impact-rules", []impactCase{
		{
			fixture: "java", args: []string{"--symbol", "LIMIT", "--file", "p/Outer.java", "--line", "4"},
			// An outer or inherited constant is not resolved: no edge. Own
			// reads its own LIMIT.
			nobody: []string{"Method.read", "Free.read", "FromMethodBase.read", "Inner.read", "Derived.read", "Own.read"},
		},
		{
			fixture: "java-bases", args: []string{"--symbol", "LIMIT", "--file", "a/Base.java"},
			nobody: []string{"C.read", "D.read"},
		},
		{
			fixture: "java-bases", args: []string{"--symbol", "LIMIT", "--file", "b/Base.java"},
			nobody: []string{"C.read", "D.read"},
		},
		{
			fixture: "java-diamond", args: []string{"--symbol", "LIMIT"},
			nobody: []string{"F.read", "D.read", "E.read"},
		},
		{
			fixture: "csharp-diamond", args: []string{"--symbol", "Limit", "--line", "5"},
			nobody: []string{"D.Read", "E.Read", "F.Read"},
		},
		{
			fixture: "php-diamond", args: []string{"--symbol", "LIMIT"},
			nobody: []string{"D.read", "E.read"},
		},
		{
			fixture: "tsx", args: []string{"--symbol", "LIMIT"},
			readers: []string{"Read", "Shorthand"},
			nobody:  []string{"Attr", "Key", "Label", "Member", "Typed"},
		},
		{
			fixture: "vue", args: []string{"--symbol", "LIMIT"},
			readers: []string{"cap"},
			nofiles: []string{"Comp.vue"},
		},
		{
			fixture: "java-expr", args: []string{"--symbol", "LIMIT", "--kind", "field"},
			readers: []string{"K.plain"},
			nobody:  []string{"K.label", "K.call"},
		},
		{
			fixture: "csharp-expr", args: []string{"--symbol", "Limit", "--line", "10"},
			readers: []string{"K.Plain"},
			nobody:  []string{"K.Named", "K.Init", "K.Anon", "K.Pattern"},
		},
		{
			fixture: "go-expr", args: []string{"--symbol", "Limit", "--file", "m/m.go", "--line", "3"},
			readers: []string{"Plain", "Mapped"},
			nobody:  []string{"Keyed", "Label"},
		},
		{
			fixture: "ts-regex", args: []string{"--symbol", "LIMIT"},
			readers: []string{"reads"},
			nobody:  []string{"matches"},
		},
		{
			fixture: "csharp-generic", args: []string{"--symbol", "Widget", "--line", "3"},
			holders: []string{"Box.Qualified"},
			others:  []string{"Box.Local"},
		},
		{
			fixture: "csharp-generic", args: []string{"--symbol", "Widget", "--line", "8"},
			holders: []string{"Box.Local"},
			others:  []string{"Box.Qualified"},
		},
		{
			fixture: "java-header", args: []string{"--symbol", "Customer", "--file", "q/Customer.java"},
			holders: []string{"Order"},
			others:  []string{"Local"},
		},
		{
			fixture: "java-header", args: []string{"--symbol", "Customer", "--file", "p/Customer.java"},
			holders: []string{"Local"},
			others:  []string{"Order"},
		},
		{
			fixture: "ts-class", args: []string{"--symbol", "LIMIT", "--kind", "variable"},
			readers: []string{"plain"},
			nobody:  []string{"LIMIT.m"},
		},
		{
			fixture: "js-class", args: []string{"--symbol", "LIMIT", "--kind", "variable"},
			readers: []string{"plain"},
			nobody:  []string{"m", "C.m", "LIMIT.m"},
		},
		{
			fixture: "py-with", args: []string{"--symbol", "tracked", "--kind", "function"},
			callers: []string{"Plain.m"},
			strays:  []string{"Local.m"},
		},
		{
			fixture: "php-var", args: []string{"--symbol", "LIMIT"},
			readers: []string{"R.viaClass"},
			nobody:  []string{"R.viaVariable"},
		},
		{
			fixture: "php-ns", args: []string{"--symbol", "Customer", "--file", "B/Customer.php"},
			holders: []string{"A.Order"},
			others:  []string{"A.Local"},
		},
		{
			fixture: "php-ns", args: []string{"--symbol", "Customer", "--file", "A/Customer.php"},
			holders: []string{"A.Local"},
			others:  []string{"A.Order"},
		},
		{
			fixture: "php-nowdoc", args: []string{"--symbol", "LIMIT"},
			readers: []string{"R.code"},
			nobody:  []string{"R.nowdoc", "R.heredoc", "R.multiline"},
		},
		{
			fixture: "php-nowdoc", args: []string{"--symbol", "Owner"},
			holders: []string{"R.code"},
			others:  []string{"R.nowdoc", "R.heredoc", "R.multiline"},
		},
		{
			fixture: "go-xtest", args: []string{"--symbol", "Limit", "--file", "p/p.go"},
			readers: []string{"Read", "readInner"},
			nobody:  []string{"read"},
		},
		{
			fixture: "go-select", args: []string{"--symbol", "Limit", "--file", "m/m.go", "--line", "3"},
			readers: []string{"Plain"},
			nobody:  []string{"Received", "Switched"},
		},
		{
			fixture: "py-qualified", args: []string{"--symbol", "Customer", "--file", "models.py"},
			holders: []string{"Order"},
			others:  []string{"Local"},
		},
		{
			fixture: "py-qualified", args: []string{"--symbol", "Customer", "--file", "svc.py"},
			holders: []string{"Local"},
			others:  []string{"Order"},
		},
		{
			fixture: "rust-path", args: []string{"--symbol", "Customer", "--file", "src/lib.rs"},
			holders: []string{"Local", "Upward"},
			others:  []string{"Order"},
		},
		{
			fixture: "rust-path", args: []string{"--symbol", "Customer", "--file", "src/other.rs"},
			holders: []string{"Order"},
			others:  []string{"Local", "Upward"},
		},
		{
			fixture: "rust-path", args: []string{"--symbol", "Buyer", "--file", "src/model.rs"},
			holders: []string{"Account"},
		},
		{
			fixture: "rust-alias-path", args: []string{"--symbol", "Customer"},
			others: []string{"Order"},
		},
		{
			fixture: "ts-namespace", args: []string{"--symbol", "Customer", "--file", "model.ts", "--line", "1"},
			others: []string{"Order"},
		},
		{
			fixture: "ts-namespace", args: []string{"--symbol", "Customer", "--file", "model.ts", "--line", "4"},
			others: []string{"Order"},
		},
		{
			fixture: "ts-namespace", args: []string{"--symbol", "Account", "--kind", "class"},
			holders: []string{"Plain"},
		},
		{
			fixture: "py-match", args: []string{"--symbol", "tracked", "--kind", "function"},
			callers: []string{"Plain.m"},
			strays:  []string{"Local.m"},
		},
		{
			fixture: "py-nested", args: []string{"--symbol", "Status"},
			others: []string{"Line"},
		},
		{
			fixture: "py-literal", args: []string{"--symbol", "Customer"},
			holders: []string{"Order"},
			others:  []string{"Tagged"},
		},
		{
			fixture: "csharp-setter", args: []string{"--symbol", "value"},
			readers: []string{"C.Read"},
			nobody:  []string{"C.Write"},
		},
		{
			fixture: "payload-comments", args: []string{"--symbol", "Customer"},
			others: []string{"Holder"},
		},
		{
			fixture: "payload-comments", args: []string{"--symbol", "Account"},
			holders: []string{"Holder"},
		},
		{
			fixture: "payload-comments", args: []string{"--symbol", "Buyer"},
			others: []string{"Event"},
		},
		{
			fixture: "payload-comments", args: []string{"--symbol", "Invoice"},
			holders: []string{"Event"},
		},
		{
			fixture: "scala-boundary", args: []string{"--symbol", "Customer"},
			others: []string{"Holder"},
		},
		{
			fixture: "scala-boundary", args: []string{"--symbol", "Account"},
			holders: []string{"Holder"},
		},
		{
			fixture: "csharp-query", args: []string{"--symbol", "Limit"},
			readers: []string{"C.Plain"},
			nobody:  []string{"C.Query"},
		},
		{
			fixture: "scala-params", args: []string{"--symbol", "Repo"},
			holders: []string{"Kept", "Pair"},
			others:  []string{"Svc"},
		},
		{
			fixture: "scala-params", args: []string{"--symbol", "Customer"},
			others: []string{"Holder"},
		},
		{
			fixture: "scala-params", args: []string{"--symbol", "Status"},
			others: []string{"Line"},
		},
		{
			fixture: "cpp-qualified", args: []string{"--symbol", "Customer", "--file", "model.h"},
			holders: []string{"Local"},
			others:  []string{"Order"},
		},
		{
			fixture: "dart", args: []string{"--symbol", "Bean"},
			holders: []string{"Braced", "Callback"},
		},
		{
			fixture: "dart", args: []string{"--symbol", "Other"},
			others: []string{"Plain"},
		},
		{
			fixture: "csharp", args: []string{"--symbol", "Limit", "--line", "10"},
			nobody: []string{"Free.Read", "Inner.Read", "Prop.Read", "Method.Read", "Derived.Read", "Nested.Read"},
		},
		{
			fixture: "php", args: []string{"--symbol", "MAX", "--kind", "variable"},
			readers: []string{"K.own"},
			nobody:  []string{"Child.inherited", "Reader.qualified"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "instrument"},
			callers: []string{"Svc.aliased", "Svc.namespaced", "Svc.reexported"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "tracked"},
			strays: []string{"Svc.aliased"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "tracked2"},
			strays: []string{"Svc.external"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "logged"},
			callers: []string{"Svc.defaulted"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "Customer"},
			holders: []string{"Svc"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "LIMIT"},
			readers: []string{"Svc.aliased"},
		},
		{
			fixture: "python", args: []string{"--symbol", "instrument"},
			callers: []string{"run", "qualified"},
		},
		{
			fixture: "python", args: []string{"--symbol", "tracked"},
			strays: []string{"run"},
		},
		{
			fixture: "python", args: []string{"--symbol", "cache"},
			strays: []string{"cached"},
		},
		{
			fixture: "python", args: []string{"--symbol", "Customer"},
			holders: []string{"Order"},
		},
		{
			fixture: "kotlin", args: []string{"--symbol", "Marker"},
			holders: []string{"Tagged"},
		},
		{
			fixture: "kotlin", args: []string{"--symbol", "M"},
			others: []string{"Tagged"},
		},
		{
			fixture: "kotlin", args: []string{"--symbol", "Plain", "--file", "a/Plain.kt"},
			holders: []string{"Imported"},
		},
		{
			fixture: "kotlin", args: []string{"--symbol", "Plain", "--file", "c/Plain.kt"},
			others: []string{"Imported"},
		},
		{
			fixture: "csharp", args: []string{"--symbol", "Marker"},
			holders: []string{"Tagged"},
		},
		{
			fixture: "csharp", args: []string{"--symbol", "Tag"},
			others: []string{"Tagged"},
		},
		{
			fixture: "rust", args: []string{"--symbol", "Customer"},
			holders: []string{"Order"},
		},
		{
			fixture: "rust", args: []string{"--symbol", "Buyer"},
			others: []string{"Order"},
		},
		{
			fixture: "phpalias", args: []string{"--symbol", "Audited"},
			holders: []string{"Shop.Order"},
		},
		{
			fixture: "phpalias", args: []string{"--symbol", "Mark"},
			others: []string{"Shop.Order"},
		},
		{
			fixture: "go", args: []string{"--symbol", "Customer", "--file", "model/model.go"},
			holders: []string{"Order"},
		},
		{
			fixture: "go", args: []string{"--symbol", "Customer", "--file", "order/order.go"},
			others: []string{"Order"},
		},
		{
			fixture: "go", args: []string{"--symbol", "Limit"},
			readers: []string{"Cap"},
		},
	})
}

// A Go file may start with a byte-order mark; its package clause is still
// read, so a same-package constant read keeps its edge. The file is written
// here because gofmt rejects a fixture that starts with one.
func TestImpactReadsGoFilesWithAByteOrderMark(t *testing.T) {
	t.Parallel()
	repo := filepath.Join(t.TempDir(), "repo")
	write(t, repo, "go.mod", "module example.invalid/bom\n\ngo 1.22\n")
	write(t, repo, "p/p.go", "package p\n\nconst Limit = 1\n")
	write(t, repo, "p/read.go", "\ufeffpackage p\n\nfunc Read() int { return Limit }\n")
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Fixture Test")
	git(t, repo, "config", "user.email", "fixture@example.invalid")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	got := impactMembersJSON(t, repo, "Limit")
	if got.Readers == nil || !impactSectionHas(*got.Readers, "Read", "in") {
		t.Fatalf("no reader Read: %+v", got.Readers)
	}
}
