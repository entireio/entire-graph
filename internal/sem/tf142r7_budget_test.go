package sem

import (
	"testing"
)

// Round seven. Two open review findings, both about work that is done BEFORE
// the guard that is supposed to bound it.
//
// Neither test uses a stopwatch. One uses an already-expired budget, the other
// flips the predicate directly, so neither can flake on a loaded shared runner.

// tf142r7TypeRecords builds a single-file symbol table in which every function
// signature references a declaration that lives in the SAME file. That is the
// shape that used to rescan the whole file slice once per reference.
func tf142r7TypeRecords(functions int) (map[string][]SymbolRecord, map[string][]SymbolRecord) {
	const path = "a.ts"
	records := make([]SymbolRecord, 0, functions+1)
	for index := 0; index < functions; index++ {
		records = append(records, SymbolRecord{
			RecordType: "symbol",
			ID:         "repo:TypeScript:a.ts:function:fn" + string(rune('a'+index%26)) + itoaTF142R7(index),
			Kind:       "function",
			Name:       "fn" + itoaTF142R7(index),
			FilePath:   path,
			Language:   "TypeScript",
			Signature:  "function fn" + itoaTF142R7(index) + "(a: Zzz): Zzz",
		})
	}
	target := SymbolRecord{
		RecordType: "symbol",
		ID:         "repo:TypeScript:a.ts:interface:Zzz",
		Kind:       "interface",
		Name:       "Zzz",
		FilePath:   path,
		Language:   "TypeScript",
	}
	records = append(records, target)

	recordsByFile := map[string][]SymbolRecord{path: records}
	symbolsByShortName := map[string][]SymbolRecord{"Zzz": {target}}
	return recordsByFile, symbolsByShortName
}

func itoaTF142R7(n int) string {
	if n == 0 {
		return "0"
	}
	var digits []byte
	for n > 0 {
		digits = append([]byte{byte('0' + n%10)}, digits...)
		n /= 10
	}
	return string(digits)
}

func collectTF142R7Relations(stop func() bool, records, byName map[string][]SymbolRecord, kinds ...string) []RelationRecord {
	spec := resolveProfile(ProfileFull)
	spec.relations = relationTypeSet(kinds...)
	var got []RelationRecord
	emitSignatureRelations(stop, records, byName, nil, spec, func(r RelationRecord) {
		got = append(got, r)
	})
	return got
}

// With the predicate already true, neither signature pass should emit anything.
func TestTF142R7TypeProducersStopWhenTheBudgetIsGone(t *testing.T) {
	t.Parallel()
	records, byName := tf142r7TypeRecords(64)
	expired := func() bool { return true }

	if got := collectTF142R7Relations(expired, records, byName, "USES_TYPE"); len(got) != 0 {
		t.Fatalf("built %d USES_TYPE relations on an expired budget", len(got))
	}
	if got := collectTF142R7Relations(expired, records, byName, "PARAM_TYPE", "RETURNS_TYPE"); len(got) != 0 {
		t.Fatalf("built %d parameter or return type relations on an expired budget", len(got))
	}
}

// TestTF142R7TypeProducersUnbudgetedAreUnchanged is the widening direction: the
// predicate must not eat legitimate input. A nil predicate (no context to stop
// it) and a predicate that never fires must both produce the complete relation set.
func TestTF142R7TypeProducersUnbudgetedAreUnchanged(t *testing.T) {
	t.Parallel()
	const functions = 64
	records, byName := tf142r7TypeRecords(functions)

	nilStop := collectTF142R7Relations(nil, records, byName, "USES_TYPE")
	if len(nilStop) != functions {
		t.Fatalf("a nil predicate changed USES_TYPE output: want %d relation(s), got %d", functions, len(nilStop))
	}
	neverStop := collectTF142R7Relations(func() bool { return false }, records, byName, "USES_TYPE")
	if len(neverStop) != len(nilStop) {
		t.Fatalf("a live-but-unexpired predicate changed USES_TYPE output: %d vs %d", len(neverStop), len(nilStop))
	}
	for index := range nilStop {
		if nilStop[index].FromID != neverStop[index].FromID ||
			nilStop[index].ToID != neverStop[index].ToID ||
			nilStop[index].Type != neverStop[index].Type ||
			nilStop[index].Resolution != neverStop[index].Resolution {
			t.Fatalf("relation %d differs between the nil and never-firing predicates", index)
		}
	}

	nilSig := collectTF142R7Relations(nil, records, byName, "PARAM_TYPE", "RETURNS_TYPE")
	neverSig := collectTF142R7Relations(func() bool { return false }, records, byName, "PARAM_TYPE", "RETURNS_TYPE")
	if len(nilSig) == 0 {
		t.Fatal("the fixture produced no PARAM_TYPE/RETURNS_TYPE relations, so this test proves nothing")
	}
	if len(neverSig) != len(nilSig) {
		t.Fatalf("a live-but-unexpired predicate changed parameter or return type output: %d vs %d", len(neverSig), len(nilSig))
	}
}
