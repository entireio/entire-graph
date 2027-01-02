package sem

import (
	"strings"
	"testing"
)

// TestCPlusPlusDefaultConstructedReceiverResolvesCalls covers the most common
// way a C++ local is created. `Ledger ledger;` is default construction — no
// `new`, no `= Ledger()`, no initialiser of any kind — and it is the form the
// language's own style guides reach for. The generic local-variable scanner
// only understands assignment shapes (`x = new T(...)`, `x = T(...)`), so a
// declaration that carries its type and nothing else produced no inferred type
// at all, and every method call on that receiver resolved to nothing.
func TestCPlusPlusDefaultConstructedReceiverResolvesCalls(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "ledger.cpp", `#include <string>

class Ledger {
public:
    int Add(int amount) const { return total_ + amount; }
    int Scale(int factor) const { return total_ * factor; }
    int Offset(int by) const { return total_ - by; }
    int Ref(int by) const { return total_ + by; }

private:
    int total_ = 0;
};

int LedgerDouble(int amount) {
    Ledger ledger;
    return ledger.Add(amount) * 2;
}

int LedgerScale(int factor) {
    Ledger ledger(factor);
    return ledger.Scale(factor);
}

int LedgerOffset(int by) {
    const Ledger ledger{by};
    return ledger.Offset(by);
}

int LedgerThroughPointer(Ledger* source, int by) {
    Ledger* ledger = source;
    return ledger->Ref(by);
}

int Ref(int by) { return by; }
`)

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	// The resolution is asserted, not just the edge: `type_inferred` is the only
	// path that reads the receiver's type, so a bare-name fallback resolving the
	// same edge by luck cannot make this test pass.
	for _, want := range [][2]string{
		{"LedgerDouble", "Ledger.Add"},
		{"LedgerScale", "Ledger.Scale"},
		{"LedgerOffset", "Ledger.Offset"},
		{"LedgerThroughPointer", "Ledger.Ref"},
	} {
		if !hasRelationByLastSegmentWithResolution(snapshot.Relations, "CALLS", want[0], want[1], "type_inferred") {
			t.Fatalf("missing type-inferred C++ CALLS %s->%s: %#v", want[0], want[1], relationsOfType(snapshot.Relations, "CALLS"))
		}
	}
}

// TestCPlusPlusNestedShadowDoesNotRetypeAParameter is the regression test for
// the one way a receiver-typing scanner can do real damage: producing a
// confidently WRONG edge instead of a missing one.
//
// localTypes is function-wide and overwrites varTypes unconditionally, so a
// declared local anywhere in the body retypes a parameter of the same name for
// the WHOLE function. C++ forbids redeclaring a parameter at function-body
// scope, so such a local is necessarily inside a nested block and shadows the
// parameter only there — but the scanner had no scope to know that. Measured
// before the guard: `ledger.Commit(amount)` on a `Ledger ledger` parameter
// resolved to Account.Commit at confidence 0.85 with resolution=type_inferred,
// and the correct edge was gone. `main`, which has no C++ declared-local
// scanner at all, resolved the same fixture correctly — so this was a
// regression introduced by the scanner, not a pre-existing gap.
//
// Both classes deliberately declare Commit, so the wrong edge is a real symbol
// and cannot be caught by the target simply not existing.
func TestCPlusPlusNestedShadowDoesNotRetypeAParameter(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "shadow.cpp", `class Ledger {
public:
    int Commit(int a) const { return a; }
};

class Account {
public:
    int Commit(int a) const { return a; }
    int Deposit(int a) const { return a; }
};

int Post(Ledger ledger, int amount) {
    if (amount > 0) {
        Account ledger;
        ledger.Deposit(amount);
    }
    return ledger.Commit(amount);
}
`)

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if !hasRelationByLastSegmentWithResolution(snapshot.Relations, "CALLS", "Post", "Ledger.Commit", "type_inferred") {
		t.Fatalf("the parameter's declared type must win over a nested-scope shadow: %#v", relationsOfType(snapshot.Relations, "CALLS"))
	}
	// The wrong edge must be absent, not merely outranked. A shadowing local
	// cannot retype the parameter for the region the parameter governs.
	for _, relation := range relationsOfType(snapshot.Relations, "CALLS") {
		if strings.HasSuffix(relation.ToID, "method:Account.Commit") {
			t.Fatalf("a nested-scope shadow retyped the parameter and produced a confidently wrong edge: %#v", relation)
		}
	}
}

// TestCPlusPlusDeclaredLocalStillTypesNonParameterNames keeps the guard honest:
// it must suppress ONLY names that collide with a parameter. A guard that
// skipped every declared local would silently undo the scanner this PR adds and
// still pass the shadowing test above.
func TestCPlusPlusDeclaredLocalStillTypesNonParameterNames(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "narrow.cpp", `class Ledger {
public:
    int Commit(int a) const { return a; }
};

int Post(int amount) {
    Ledger ledger;
    return ledger.Commit(amount);
}
`)

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if !hasRelationByLastSegmentWithResolution(snapshot.Relations, "CALLS", "Post", "Ledger.Commit", "type_inferred") {
		t.Fatalf("a declared local whose name is not a parameter must still be typed: %#v", relationsOfType(snapshot.Relations, "CALLS"))
	}
}
