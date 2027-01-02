package sem

import "testing"

// TestFSharpJuxtapositionCallExtraction covers F#'s ordinary call syntax.
// `add ledger amount` — a function applied by writing its arguments beside it,
// with no dot and no parentheses — is how F# calls a function. The dotted
// scanners need a `.` and the generic scanner needs `name(`, so plain
// application matched nothing: a module of functions calling each other
// produced no CALLS edge at all while `capabilities --json` advertises CALLS
// for F#.
func TestFSharpJuxtapositionCallExtraction(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/Ledger.fs", `module Fixtures.Ledger

type Ledger = { Total: int }

let add (ledger: Ledger) (amount: int) : int =
    ledger.Total + amount

let scale (factor: int) (amount: int) : int =
    factor * amount

let describe (label: string) (amount: int) : string =
    label + string amount

let double (amount: int) : int =
    add { Total = 0 } amount * 2

let report (amount: int) : string =
    describe "total: " (scale 2 amount)
`)

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range [][2]string{
		{"double", "add"},
		{"report", "describe"},
		{"report", "scale"},
	} {
		if !hasRelationByLastSegment(snapshot.Relations, "CALLS", want[0], want[1]) {
			t.Fatalf("missing F# juxtaposition CALLS %s->%s: %#v", want[0], want[1], relationsOfType(snapshot.Relations, "CALLS"))
		}
	}
}

// A documentation string is where a worked example lives, so the leak was not
// hypothetical: this file's `describe` gained a CALLS edge to `add` purely from
// the example inside its own docstring.
func TestFSharpDocstringExampleIsNotACall(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/Doc.fs", "module Doc\n\nlet add (a: int) (b: int) = a + b\n\nlet describe () =\n    let usage = \"\"\"\nExample:\nadd 1 2\n\"\"\"\n    usage.Length\n")

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if hasRelationByLastSegment(snapshot.Relations, "CALLS", "describe", "add") {
		t.Fatalf("an example inside a triple-quoted docstring became a call: %#v", relationsOfType(snapshot.Relations, "CALLS"))
	}
}

// TestFSharpJuxtapositionResolvesOpenedModuleCalls covers the other half of the
// scan's bound. Restricting the callable set to this file's own definitions made
// the ordinary shape of a multi-file F# project invisible: `open Ledger` then
// `add total 5` produced nothing, while the qualified `Ledger.add total 5` on
// the next line produced an edge.
func TestFSharpJuxtapositionResolvesOpenedModuleCalls(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/Ledger.fs", `module Ledger

let add (total: int) (amount: int) = total + amount
`)
	writeFile(t, repo, "src/Program.fs", `module Program

open Ledger

let run (total: int) =
    add total 5
`)
	writeFile(t, repo, "src/Silent.fs", `module Silent

let quiet (total: int) =
    add total 5
`)

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if !hasRelationByLastSegment(snapshot.Relations, "CALLS", "run", "add") {
		t.Fatalf("missing F# CALLS run->add through `open Ledger`: %#v", relationsOfType(snapshot.Relations, "CALLS"))
	}
	// Without an `open`, the bare name is not in scope and must not resolve:
	// the callable set is what bounds the scan, not the workspace.
	if hasRelationByLastSegment(snapshot.Relations, "CALLS", "quiet", "add") {
		t.Fatalf("a bare name resolved without an `open` bringing it into scope: %#v", relationsOfType(snapshot.Relations, "CALLS"))
	}
}
