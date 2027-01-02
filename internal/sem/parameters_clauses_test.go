package sem

import "testing"

// End to end: the block-forwarding flow the spelling exists to match. `g` is the
// control — it always produced its edge — so a failure here is about `f` alone.
func TestRubyBlockForwardingEmitsDataFlow(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "a.rb", "def sink(b)\n  b\nend\n\ndef f(&block)\n  sink(&block)\nend\n\ndef g(*args)\n  sink(*args)\nend\n")
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	flows := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type != "DATA_FLOWS" {
			continue
		}
		for _, evidence := range relation.Evidence {
			flows[evidence.Detail] = true
		}
	}
	if !flows["*args -> sink()"] {
		t.Fatalf("control splat flow missing; got %v", flows)
	}
	if !flows["&block -> sink()"] {
		t.Fatalf("block-forwarding DATA_FLOWS edge missing; got %v", flows)
	}
}
