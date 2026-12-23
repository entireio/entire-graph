package cli

import "testing"

func TestDispatchMemoryBudget(t *testing.T) {
	t.Parallel()
	for _, verb := range []string{
		"diff", "analyze", "commit", "checkpoint", "risk", "stats",
		"snapshot", "symbols", "edges", "query", "search", "store", "context",
		"index", "health", "def", "explain", "neighbors", "impact",
	} {
		t.Run(verb, func(t *testing.T) {
			starts, stops := 0, 0
			opts := Options{startMemoryBudget: func() func() {
				starts++
				return func() { stops++ }
			}}
			// Stop at flag parsing so no repository or transcript is read.
			if err := Run(t.Context(), opts, []string{verb, "--invalid-budget-test-flag"}); err == nil {
				t.Fatal("expected flag error")
			}
			if starts != 1 || stops != 1 {
				t.Fatalf("budget started %d times and stopped %d times, want one of each", starts, stops)
			}
		})
	}
}

func TestLightweightCommandsSkipMemoryBudget(t *testing.T) {
	t.Parallel()
	for _, args := range [][]string{nil, {"version"}, {"help"}, {"capabilities"}, {"query", "--help"}, {"unknown"}} {
		opts := Options{startMemoryBudget: func() func() {
			t.Errorf("unexpected memory controller for %q", args)
			return func() {}
		}}
		_ = Run(t.Context(), opts, args)
	}
}
