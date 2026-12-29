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

func TestMemoryLimitUsesCapturedEnvironment(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_MEMORY_LIMIT_BYTES", "1")
	opts := Options{Env: EnvFromOS(), startMemoryBudget: func() func() { return func() {} }}
	t.Setenv("ENTIRE_GRAPH_MEMORY_LIMIT_BYTES", "bad")
	run := func() error { return Run(t.Context(), opts, []string{"index", "--worktree"}) }
	if err := run(); ExitCode(err) != ExitMemoryLimit {
		t.Fatalf("captured limit lost: %v", err)
	}
	opts.Env.MemoryLimitBytes = ""
	if err := run(); err == nil || err.Error() != "index is HEAD-only; --worktree is not supported" {
		t.Fatalf("cleared setting must leave index validation intact: %v", err)
	}
	opts.Env.MemoryLimitBytes = "1"
	opts.startMemoryBudget = nil
	if err := run(); ExitCode(err) != ExitError {
		t.Fatalf("library invocation started a process budget: %v", err)
	}
}
