package sem

import (
	"fmt"
	"testing"
)

// Round eleven. Three open review findings from the same class as prior
// rounds: work that runs past the point the caller's context stopped because
// the guard checked the wrong place, or checked two unrelated places
// independently.

// TestTF142R11RegistrationAliasScanStopsIteratingNotJustReading strengthens
// round eight's coverage of the provider.go:1165 finding: a gated reader that
// merely refuses reads is not enough, because a refused read still
// `continue`s the loop. This proves the loop itself breaks on the predicate
// -- stop is polled once per path and the loop halts the iteration after it
// first reports true, rather than being polled 200 times for 200 paths.
func TestTF142R11RegistrationAliasScanStopsIteratingNotJustReading(t *testing.T) {
	t.Parallel()
	paths := make([]string, 0, 200)
	for i := 0; i < 200; i++ {
		paths = append(paths, fmt.Sprintf("commands/cmd%d.json", i))
	}
	read := func(string) (string, bool) { return `{"function":"handler"}`, true }

	visited := 0
	stop := func() bool { visited++; return visited > 1 }
	collectRegistrationAliases(stop, paths, read)
	if visited > 3 {
		t.Fatalf("collectRegistrationAliases kept iterating past its stop predicate: %d poll(s) for %d path(s)", visited, len(paths))
	}
}
