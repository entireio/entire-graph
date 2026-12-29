package sem

import (
	"fmt"
	"strings"
	"testing"
)

// TestCPlusPlusInClassMethodDeclarationsAreExtracted covers the declarations a
// C++ header exists to hold. A header declares an interface — constructors,
// destructor, const/static/noexcept/override members, operators — and defines
// almost none of it; the definitions live in the .cpp as `Type::method`. None
// of those declarations were extracted, so a class whose members are declared
// in the body and defined out of line contributed no method symbols at all: no
// symbol to search for, no CONTAINS edge, and nothing for a typed receiver to
// resolve a call to.
func TestCPlusPlusInClassMethodDeclarationsAreExtracted(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "ledger.hpp", `#pragma once

class Ledger {
public:
    Ledger();
    explicit Ledger(int seed);
    ~Ledger();
    int Add(int amount) const;
    static int Version();
    void Reset() noexcept;
    virtual int Over(int factor) const override;
    Ledger& operator=(const Ledger& other);
    int Inline(int x) { return x; }

private:
    int total_ = 0;
    int (*handler_)(int);
};

struct Config {
    int Load(const char* path);
    int size;
};
`)
	for _, want := range []string{
		"method:Ledger.Ledger",
		"method:Ledger.~Ledger",
		"method:Ledger.Add",
		"method:Ledger.Version",
		"method:Ledger.Reset",
		"method:Ledger.Over",
		"method:Ledger.Inline",
		"method:Config.Load",
	} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
	// Data members must stay data. A function-POINTER member is the shape that
	// looks most like a method declaration and is not one, and #174 classifies
	// it as a field; this must not take it back.
	for _, want := range []string{"field:Ledger.total_", "field:Ledger.handler_", "field:Config.size"} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
	if _, ok := got["method:Ledger.handler_"]; ok {
		t.Errorf("function-pointer member was reclassified as a method: %#v", mapKeys(got))
	}
}

// TestCPlusPlusOperatorDeclarationsExtractRealNames pins that a bodyless
// operator overload is extracted under the name it is written with.
// maskCPlusPlusOperatorCall rewrites the operator token before tree-sitter sees
// the file, so the stand-in identifier is padded to the width of the operator's
// own name (`operator=` -> `op_______`). Names are sliced from the UNMASKED
// source at the node's byte range, so preserving that width is what makes the
// real spelling readable — and what keeps two overloads on one class from
// collapsing onto a single `op`.
func TestCPlusPlusOperatorDeclarationsExtractRealNames(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "ledger.hpp", `class Ledger {
public:
    Ledger& operator=(const Ledger& other);
    bool operator ==(const Ledger& other) const;
    bool operator != (const Ledger& other) const;
    int Add(int amount) const;
};
`)
	for _, want := range []string{
		"method:Ledger.Add",
		"method:Ledger.operator=",
		"method:Ledger.operator==",
		"method:Ledger.operator!=",
	} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %s: %#v", want, mapKeys(got))
		}
	}
	for name := range got {
		if strings.Contains(name, "op_") || name == "method:Ledger.op" {
			t.Errorf("leaked a masked stand-in name %q: %#v", name, mapKeys(got))
		}
	}
}

// TestCPlusPlusMemberDeclarationScannerStaysInClassBodies pins the declarations
// that share a node type with an in-class method declaration and are not one.
// A local variable, a top-level prototype and a friend declaration are all
// `declaration` nodes; only the ones directly inside a class body are members.
func TestCPlusPlusMemberDeclarationScannerStaysInClassBodies(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "ledger.cpp", `int Peek(int x);

class Ledger {
public:
    int Add(int amount) const;
    friend int Peek(int x);
};

int Ledger::Add(int amount) const {
    Ledger other;
    int Shadow(int y);
    return amount + other.total_;
}
`)
	if _, ok := got["method:Ledger.Add"]; !ok {
		t.Errorf("missing method:Ledger.Add: %#v", mapKeys(got))
	}
	for _, unwanted := range []string{
		// Declared inside a function body, not a class body.
		"method:Ledger.other", "method:Ledger.Shadow", "method:Ledger.Add.Shadow",
		// A friend is not a member: it is granted access, not declared on the class.
		"method:Ledger.Peek",
		// A namespace-scope prototype has no container to be a member of.
		"method:Peek",
	} {
		if _, ok := got[unwanted]; ok {
			t.Errorf("extracted %q, which is not an in-class method declaration: %#v", unwanted, mapKeys(got))
		}
	}
}

// TestCStructMembersAreNotMethods keeps the change to C++. C has no member
// functions: a callable-looking member of a C struct is a function pointer, and
// #174 classifies it as data.
func TestCStructMembersAreNotMethods(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "buffer.c", `struct Buffer {
    int (*on_flush)(int);
    int len;
};
`)
	if _, ok := got["field:Buffer.on_flush"]; !ok {
		t.Errorf("missing field:Buffer.on_flush: %#v", mapKeys(got))
	}
	if _, ok := got["method:Buffer.on_flush"]; ok {
		t.Errorf("a C struct member was extracted as a method: %#v", mapKeys(got))
	}
}

// TestCPlusPlusMemberFunctionTemplatesAreExtracted covers a declaration the
// class body does not hold directly. `template<class T> T Get();` parses as a
// declaration inside a template_declaration, and the template_declaration is
// what sits in the class body — so a scanner that required the class body to be
// the DIRECT parent dropped every member function template, which is most of
// the interface of a container or a traits class.
func TestCPlusPlusMemberFunctionTemplatesAreExtracted(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "box.hpp", `template<class T> T FreeGet();

class Box {
public:
    template<class U> U Get();
    template<class U> U* GetPtr();
    template<class U> U& GetRef();
    int Plain();
};
`)
	for _, want := range []string{"method:Box.Get", "method:Box.GetPtr", "method:Box.GetRef", "method:Box.Plain"} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
	// A namespace-scope function template is not a member of anything; stepping
	// through the template wrapper must not reach outside a class body.
	if _, ok := got["method:Box.FreeGet"]; ok {
		t.Errorf("namespace-scope template extracted as a member: %#v", mapKeys(got))
	}
}

// TestCPlusPlusCommaSeparatedMemberDeclarations covers a declaration that
// declares more than one method. C++ allows `void Start(), Stop();` and
// tree-sitter hangs both declarators off the one node; reading only the node's
// first `declarator` field kept `Start` and lost `Stop` entirely — the field
// pass deliberately ignores plain function declarators, so nothing else would
// have picked it up.
func TestCPlusPlusCommaSeparatedMemberDeclarations(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "runner.hpp", `class Runner {
public:
    void Start(), Stop();
    int Restart(), state;
    int a, b;
};
`)
	for _, want := range []string{
		"method:Runner.Start", "method:Runner.Stop", "method:Runner.Restart",
		"field:Runner.state", "field:Runner.a", "field:Runner.b",
	} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
	// Methods sharing a declaration must not share a fingerprint: rename
	// matching reads two symbols with one fingerprint as one symbol moving.
	start, stop := got["method:Runner.Start"], got["method:Runner.Stop"]
	if start.Fingerprint == stop.Fingerprint {
		t.Errorf("Start and Stop share fingerprint %q (signatures %q / %q)", start.Fingerprint, start.Signature, stop.Signature)
	}

	// A shared declaration is only syntax ownership, not a shared method body.
	// Editing a sibling data member must not report the unchanged method as a
	// body change during entity comparison.
	after := memberIndex(t, "runner_after.hpp", `class Runner {
public:
    void Start(), Stop();
    int Restart(), status;
    int a, b;
};
`)
	if restart, ok := after["method:Runner.Restart"]; !ok {
		t.Fatalf("missing method:Runner.Restart after sibling edit: %#v", mapKeys(after))
	} else if restart.BodyHash != got["method:Runner.Restart"].BodyHash {
		t.Errorf("Restart body hash changed after editing only its sibling: %q -> %q", got["method:Runner.Restart"].BodyHash, restart.BodyHash)
	}
}

// TestCPlusPlusDeeplyPointedReturnTypeIsExtracted covers the same fixed-budget
// trap on the other declarator walk. A pointer return type wraps the
// function_declarator once per `*`, so a method returning `int********` nests
// eight levels and a walk bounded by a picked number never reaches the
// function_declarator — the method disappears with no diagnostic. The parse
// tree is the bound.
func TestCPlusPlusDeeplyPointedReturnTypeIsExtracted(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "deep.hpp", `class Deep {
public:
    int *One();
    int ********Eight();
    int *********Nine();
};
`)
	for _, want := range []string{"method:Deep.One", "method:Deep.Eight", "method:Deep.Nine"} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
}

// TestCPlusPlusMemberTemplateCarriesItsTemplateHead pins what a member function
// template reports. The class body holds the `template_declaration`, and the
// declaration inside it is only the part after `template<...>`, so reading the
// inner node left the head, its parameters and any constraints out of the
// signature, the body hash and the source range. Two overloads separated only
// by their template parameters then shared one fingerprint — which rename
// matching reads as one symbol — and an edit confined to the head produced no
// entity change at all, so nothing downstream saw the file move.
func TestCPlusPlusMemberTemplateCarriesItsTemplateHead(t *testing.T) {
	t.Parallel()
	oneSource := `class Ledger {
public:
    template<class T>
    T Get();
};
`
	one := memberIndex(t, "one.hpp", oneSource)
	two := memberIndex(t, "two.hpp", `class Ledger {
public:
    template<class T, class U>
    T Get();
};
`)
	first, ok := one["method:Ledger.Get"]
	if !ok {
		t.Fatalf("missing method:Ledger.Get: %#v", mapKeys(one))
	}
	second, ok := two["method:Ledger.Get"]
	if !ok {
		t.Fatalf("missing method:Ledger.Get: %#v", mapKeys(two))
	}
	if !strings.Contains(first.Signature, "template<class T>") {
		t.Errorf("signature dropped the template head: %q", first.Signature)
	}
	if first.Fingerprint == second.Fingerprint {
		t.Errorf("template heads %q and %q share fingerprint %s", first.Signature, second.Signature, first.Fingerprint)
	}
	if first.BodyHash == second.BodyHash {
		t.Errorf("template heads %q and %q share body hash %s", first.Signature, second.Signature, first.BodyHash)
	}
	// The head is on line 3 and the declaration on line 4; the symbol must span
	// the whole construct, or a reviewer following the range lands past it.
	if first.StartLine != 3 {
		t.Errorf("range starts at line %d, want the template head on line 3 (%d-%d)", first.StartLine, first.StartLine, first.EndLine)
	}
	if got := oneSource[first.sourceStartByte:first.sourceEndByte]; !strings.HasPrefix(got, "template<class T>") {
		t.Errorf("exact source range dropped the template head: %q", got)
	}
}

// TestCPlusPlusFunctionPointerReturningMemberIsAMethod separates the two C++
// member shapes that both put a declarator in parentheses.
// `int (*Factory())(double);` is a METHOD returning a function pointer: the
// name sits on a function_declarator nested inside the parens. It was rejected
// by the declaration pass and picked up by the field pass instead — whose
// descendant search jumps straight past that nested declarator — so a member
// function was reported as data. `int (*handler_)(int);` has the same outer
// shape, holds a bare identifier in its parens, and must stay a field.
func TestCPlusPlusFunctionPointerReturningMemberIsAMethod(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "factory.hpp", `class Ledger {
public:
    int (*Factory())(double);
    int (*handler_)(int);
    int (*table_[4])(int);
};
`)
	factory, ok := got["method:Ledger.Factory"]
	if !ok {
		t.Fatalf("missing method:Ledger.Factory: %#v", mapKeys(got))
	}
	if !strings.Contains(factory.Signature, "Factory") {
		t.Errorf("unexpected signature %q", factory.Signature)
	}
	if _, ok := got["field:Ledger.Factory"]; ok {
		t.Errorf("the same declaration is in the graph twice, as field and method: %#v", mapKeys(got))
	}
	// Function-POINTER data members keep their classification.
	for _, want := range []string{"field:Ledger.handler_", "field:Ledger.table_"} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
	for _, unwanted := range []string{"method:Ledger.handler_", "method:Ledger.table_"} {
		if _, ok := got[unwanted]; ok {
			t.Errorf("function-pointer member reclassified as a method: %q", unwanted)
		}
	}
}

// TestCPlusPlusReceiverCallResolvesToTheOutOfLineDefinition pins where a call on
// a typed C++ receiver lands. Extracting in-class declarations gave
// `methodsByContainer` a `Ledger.Add` entry, and that higher-confidence typed
// path then beat the unique-name fallback that used to find the real code — so
// `l.Add(3)` started resolving to the header's BODYLESS declaration instead of
// the definition in the .cpp. The implementation lost its callers, and impact
// on it reported nothing.
func TestCPlusPlusReceiverCallResolvesToTheOutOfLineDefinition(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "ledger.hpp", `#pragma once
class Ledger {
public:
    int Add(int amount) const;
};
`)
	writeFile(t, repo, "ledger.cpp", `#include "ledger.hpp"
int Ledger::Add(int amount) const { return amount + 1; }
`)
	writeFile(t, repo, "main.cpp", `#include "ledger.hpp"
int run() {
    Ledger* l = new Ledger();
    return l->Add(3);
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	var targets []string
	for _, relation := range snapshot.Relations {
		if relation.Type != "CALLS" {
			continue
		}
		if from := byID[relation.FromID]; from.Name != "run" {
			continue
		}
		to := byID[relation.ToID]
		targets = append(targets, fmt.Sprintf("%s:%s@%s:%d", to.Kind, to.Name, to.FilePath, to.StartLine))
	}
	want := "function:Add@ledger.cpp:2"
	if len(targets) != 1 || targets[0] != want {
		t.Errorf("run() calls %v, want exactly [%s] — the definition, not the header declaration", targets, want)
	}
}

// The namespace is part of the member's name (acct.Ledger.Add).
// A receiver of type acct::Ledger still reaches its out-of-line definition.
func TestCPlusPlusNamespacedReceiverCallResolvesToTheOutOfLineDefinition(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "ledger.hpp", `namespace acct {
class Ledger {
public:
    int Add(int amount) const;
};
}
`)
	writeFile(t, repo, "main.cpp", `#include "ledger.hpp"
int run() {
    acct::Ledger* ledger = new acct::Ledger();
    return ledger->Add(3);
}
`)
	// A file without a namespace block retains its original short ID.
	// A definition inside the namespace also records the class qualifier.
	for _, tc := range []struct {
		definition string
		want       string
	}{
		{"int acct::Ledger::Add(int amount) const { return amount + 1; }", "function:Add@ledger.cpp:2"},
		{"namespace acct { int Ledger::Add(int amount) const { return amount + 1; } }", "function:acct.Ledger.Add@ledger.cpp:2"},
	} {
		writeFile(t, repo, "ledger.cpp", "#include \"ledger.hpp\"\n"+tc.definition+"\n")
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		byID := map[string]SymbolRecord{}
		for _, symbol := range snapshot.Symbols {
			byID[symbol.ID] = symbol
		}
		var targets []string
		for _, relation := range snapshot.Relations {
			if relation.Type != "CALLS" || byID[relation.FromID].Name != "run" {
				continue
			}
			to := byID[relation.ToID]
			targets = append(targets, fmt.Sprintf("%s:%s@%s:%d", to.Kind, to.QualifiedName, to.FilePath, to.StartLine))
		}
		if len(targets) != 1 || targets[0] != tc.want {
			t.Errorf("run() calls %v, want exactly [%s] for %s", targets, tc.want, tc.definition)
		}
	}
}

func TestCPlusPlusOutOfLineDefinitionDoesNotCrossNamespaces(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "a.hpp", `namespace a { class Ledger { public: int Add(int amount); }; }`)
	writeFile(t, repo, "b.cpp", `namespace b { class Ledger {}; }
int b::Ledger::Add(int amount) { return amount; }
`)
	writeFile(t, repo, "main.cpp", `#include "a.hpp"
int run() { a::Ledger ledger; return ledger.Add(3); }
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" && byID[relation.FromID].Name == "run" && byID[relation.ToID].FilePath == "b.cpp" {
			t.Fatalf("a::Ledger call crossed namespaces to %#v", byID[relation.ToID])
		}
	}
}

func TestCPlusPlusNestedClassDefinitionUsesLexicalOwner(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "outer.hpp", `class Outer {
public:
    class Inner { public: int Fetch(); };
};
`)
	writeFile(t, repo, "outer.cpp", `#include "outer.hpp"
int Outer::Inner::Fetch() { return 1; }
`)
	writeFile(t, repo, "main.cpp", `#include "outer.hpp"
int run() { Outer::Inner inner; return inner.Fetch(); }
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	if RustEngineEnabled() {
		inner, ok := findSymbolByQualifiedName(snapshot.Symbols, "Outer.Inner")
		method, found := findSymbolByQualifiedName(snapshot.Symbols, "Outer.Inner.Fetch")
		if !ok || !found || method.ContainerID != inner.ID || method.FilePath != "outer.hpp" {
			t.Fatalf("missing qualified member declaration under its type: %s", symbolNames(snapshot.Symbols))
		}
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	var targets []string
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" && byID[relation.FromID].Name == "run" {
			to := byID[relation.ToID]
			targets = append(targets, fmt.Sprintf("%s:%s@%s:%d", to.Kind, to.Name, to.FilePath, to.StartLine))
		}
	}
	want := "function:Fetch@outer.cpp:2"
	if len(targets) != 1 || targets[0] != want {
		t.Fatalf("run() calls %v, want exactly [%s] for nested class", targets, want)
	}
}

func TestCPlusPlusOutOfLineDefinitionAllowsInlineNamespaceElision(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "api.hpp", `namespace api { inline namespace v1 {
class Client { public: int Fetch(); };
} }
`)
	writeFile(t, repo, "api.cpp", `#include "api.hpp"
int api::Client::Fetch() { return 1; }
`)
	writeFile(t, repo, "main.cpp", `#include "api.hpp"
int run() { api::Client client; return client.Fetch(); }
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	var targets []string
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" && byID[relation.FromID].Name == "run" {
			to := byID[relation.ToID]
			targets = append(targets, fmt.Sprintf("%s:%s@%s:%d", to.Kind, to.Name, to.FilePath, to.StartLine))
		}
	}
	want := "function:Fetch@api.cpp:2"
	if len(targets) != 1 || targets[0] != want {
		t.Fatalf("run() calls %v, want exactly [%s] through inline-namespace elision", targets, want)
	}
}

func TestCPlusPlusNamespaceCommentDoesNotEnableElision(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "api.hpp", `namespace api { /* inline */ namespace v1 {
class Client { public: int Fetch(); };
} }
`)
	writeFile(t, repo, "wrong.cpp", `namespace api { class Client {}; }
int api::Client::Fetch() { return 1; }
`)
	writeFile(t, repo, "main.cpp", `#include "api.hpp"
int run() { api::v1::Client client; return client.Fetch(); }
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" && byID[relation.FromID].Name == "run" && byID[relation.ToID].FilePath == "wrong.cpp" {
			t.Fatalf("namespace comment enabled false inline elision to %#v", byID[relation.ToID])
		}
	}
}

func TestCPlusPlusOverloadsDoNotUseArbitraryBodyfulMethod(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "ledger.hpp", `class Ledger {
public:
    int Add(int amount) { return amount; }
    double Add(double amount);
};
`)
	writeFile(t, repo, "main.cpp", `#include "ledger.hpp"
double run() { Ledger ledger; return ledger.Add(3.5); }
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	byID := map[string]SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		byID[symbol.ID] = symbol
	}
	for _, relation := range snapshot.Relations {
		if relation.Type == "CALLS" && byID[relation.FromID].Name == "run" {
			t.Fatalf("ambiguous overload call resolved arbitrarily to %#v", byID[relation.ToID])
		}
	}
}

func TestCPlusPlusDeclarationOverloadIDsSurviveSiblingEdits(t *testing.T) {
	t.Parallel()
	ids := func(source string) []string {
		entities, _ := TreeSitterParser{}.Parse("ledger.hpp", source)
		var out []string
		for _, symbol := range entitySymbols("local/test", "ledger.hpp", "C++", entities) {
			if symbol.Kind == "method" && symbol.Name == "Add" {
				out = append(out, symbol.ID)
			}
		}
		return out
	}
	before := ids(`class Ledger { public: int Add(int); int Add(double); };`)
	after := ids(`class Ledger { public: int Add(long); int Add(double); };`)
	if len(before) != 2 || len(after) != 2 {
		t.Fatalf("overload IDs before=%v after=%v, want two each", before, after)
	}
	if before[0] == after[0] {
		t.Fatalf("changed declaration retained its old signature ID: %v", before[0])
	}
	if before[1] != after[1] {
		t.Fatalf("signature edit retired untouched sibling ID: before=%v after=%v", before, after)
	}
	lone := ids(`class Ledger { public: int Add(int); };`)
	changed := ids(`class Ledger { public: int Add(long); };`)
	if len(changed) != 1 || changed[0] != after[0] {
		t.Fatalf("lone declaration should use the same signature key: changed=%v after=%v", changed, after)
	}
	inserted := ids(`class Ledger { public: int Add(char); int Add(int); int Add(double); };`)
	reordered := ids(`class Ledger { public: int Add(double); int Add(int); };`)
	if len(lone) != 1 || len(inserted) != 3 || len(reordered) != 2 {
		t.Fatal("missing declarations")
	}
	if lone[0] != before[0] || inserted[1] != before[0] || inserted[2] != before[1] || reordered[1] != before[0] || reordered[0] != before[1] {
		t.Fatalf("insertion/reorder changed IDs: lone=%v before=%v inserted=%v reordered=%v", lone, before, inserted, reordered)
	}

	// The emitted signature includes parameter names and collapses whitespace.
	named := ids(`class Ledger { public: int   Add(int amount); };`)
	renamed := ids(`class Ledger { public: int   Add(int value); };`)
	if len(named) != 1 || !strings.HasSuffix(named[0], "#sig:"+hash("int Add(int amount)")) {
		t.Fatalf("expected a hash of the normalized signature, got %v", named)
	}
	if len(renamed) != 1 || renamed[0] == named[0] {
		t.Fatalf("parameter rename should change the ID: before=%v after=%v", named, renamed)
	}

	// Both conditional blocks contribute declarations to the static graph.
	repeated := ids(`class Ledger { public:
#if FLAG
	int Add(int);
#endif
#if !FLAG
	int Add(int);
#endif
};`)
	if len(repeated) != 2 || repeated[0] != lone[0] || repeated[1] != lone[0]+"#2" {
		t.Fatalf("expected occurrence order within the same signature: lone=%v repeated=%v", lone, repeated)
	}
}

func mapKeys(in map[string]Entity) []string {
	out := make([]string, 0, len(in))
	for key := range in {
		out = append(out, key)
	}
	return out
}
