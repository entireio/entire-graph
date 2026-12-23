package cli

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestRustInlineTestCallers(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	const src = `fn compute() {}
fn production() { compute(); }
fn second() {}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks() { compute(); }
    fn test_helper() { second(); }
    #[test]
    fn checks_helper() { test_helper(); }
}
`
	if err := os.WriteFile(filepath.Join(repo, "lib.rs"), []byte(src), 0600); err != nil {
		t.Fatal(err)
	}
	snap, err := sem.BuildProviderSnapshotWithOptions(t.Context(), repo, "test", sem.ProviderSnapshotOptions{Worktree: true, Profile: sem.ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	for _, exclude := range []bool{false, true} {
		tests := 1
		if exclude {
			tests = 0
		}
		neighbors := buildNeighborResponseOnDisk(snap, neighborFlags{Symbol: "compute", Relation: "CALLS", Direction: "in", Depth: 1, Limit: 10, ExcludeTests: exclude})
		if len(neighbors.Matches) != 1 {
			t.Fatalf("unexpected focus: %+v", neighbors.Matches)
		}
		incoming := neighbors.Matches[0].Incoming
		if len(incoming) != tests+1 || incoming[0].Endpoint.Name != "production" || !exclude && incoming[1].Endpoint.TestRole != "entry" {
			t.Fatalf("exclude=%v: incoming %+v", exclude, incoming)
		}
		// The helper has a conventional test name but is not an entry point.
		viaHelper := buildImpactResponseOnDisk(snap, impactFlags{Symbol: "second", Depth: 0, PathLimits: defaultImpactPathLimits(), Limit: 10, ExcludeTests: exclude})
		walk := viaHelper.Traversal
		if walk == nil || len(walk.CoveringTests) != tests || len(walk.Results) != tests {
			t.Fatalf("exclude=%v: helper traversal %+v", exclude, walk)
		}
		if !exclude && (walk.Results[0].Endpoint.TestRole != "helper" || walk.CoveringTests[0].Endpoint.Name != "checks_helper") {
			t.Fatalf("wrong covering test: %+v", walk)
		}
		for _, depth := range []int{2, 0} {
			flags := impactFlags{Symbol: "compute", Depth: depth, PathLimits: defaultImpactPathLimits(), Limit: 10, ExcludeTests: exclude}
			impact := buildImpactResponseOnDisk(snap, flags)
			if impact.ProductionCallers != 1 || impact.TestCallers != tests || impact.Callers.Total != tests+1 {
				t.Fatalf("exclude=%v, depth=%d: %+v", exclude, depth, impact)
			}
			if depth == 0 {
				if impact.Traversal == nil || len(impact.Traversal.CoveringTests) != tests || !exclude && impact.Traversal.CoveringTests[0].Endpoint.Name != "checks" {
					t.Fatalf("exclude=%v: traversal %+v", exclude, impact.Traversal)
				}
			}
			data, err := json.Marshal(impact)
			if err != nil {
				t.Fatal(err)
			}
			text := string(boundedImpactText(impact, 4096))
			if !strings.Contains(string(data), `"name":"production"`) || !strings.Contains(text, "production (") ||
				strings.Contains(string(data), `"name":"checks"`) == exclude || strings.Contains(text, "checks (") == exclude {
				t.Fatalf("exclude=%v, depth=%d: %s\n%s", exclude, depth, data, text)
			}
			if !exclude && (!strings.Contains(string(data), `"test_role":"entry"`) || depth == 2 && !strings.Contains(text, "Tests (1)")) {
				t.Fatalf("missing test classification: %s\n%s", data, text)
			}
		}
	}
	helper := buildImpactResponseOnDisk(snap, impactFlags{Symbol: "second", Depth: 2, Limit: 10})
	if text := string(boundedImpactText(helper, 4096)); !strings.Contains(text, "[test helper]") || strings.Contains(text, "run these after editing") {
		t.Fatalf("test helper advertised as runnable: %s", text)
	}
	// A row limit must not change the breakdown of callers.
	capped := buildImpactResponseOnDisk(snap, impactFlags{Symbol: "compute", Depth: 2, Limit: 1})
	if len(capped.Callers.Entries) != 1 || capped.ProductionCallers != 1 || capped.TestCallers != 1 {
		t.Fatalf("capped impact: %+v", capped)
	}
}
