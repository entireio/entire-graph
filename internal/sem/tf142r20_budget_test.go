package sem

import "testing"

func TestTF142R20RegistrationAliasFinalizeStopsWhenTheBudgetIsGone(t *testing.T) {
	t.Parallel()
	read := func(string) (string, bool) { return `{"function":"sharedHandler"}`, true }
	paths := []string{"commands/z.json", "commands/a.json"}

	calls := 0
	stop := func() bool {
		calls++
		return calls >= 3
	}
	aliases := collectRegistrationAliases(stop, paths, read)
	got := aliases["sharedHandler"]
	if len(got) != 2 {
		t.Fatalf("both manifests should be indexed before finalize, got %v", got)
	}
	if got[0] != "z" || got[1] != "a" {
		t.Fatalf("finalize must skip sort/dedupe once stopped: got %v, want [z a] in append order", got)
	}
}
