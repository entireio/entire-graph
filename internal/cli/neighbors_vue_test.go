package cli

import (
	"os"
	"reflect"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestVueSpecNeighborsExcludeTests(t *testing.T) {
	for _, tt := range []struct{ app, symbol, spec string }{
		{"taskboard", "useDragDrop", "src/composables/useDragDrop.spec.ts"},
		{"helpdesk", "isBreached", "tests/unit/sla.spec.js"},
	} {
		t.Run(tt.app, func(t *testing.T) {
			repo := t.TempDir()
			if err := os.CopyFS(repo, os.DirFS("../sem/testdata/vuecorpus/"+tt.app)); err != nil {
				t.Fatal(err)
			}
			snap, err := sem.BuildProviderSnapshotWithOptions(t.Context(), repo, "test", sem.ProviderSnapshotOptions{Worktree: true, Profile: sem.ProfileFull})
			if err != nil {
				t.Fatal(err)
			}
			incoming := func(kind string, exclude bool) []neighborEdge {
				t.Helper()
				res := buildNeighborResponseOnDisk(snap, neighborFlags{Symbol: tt.symbol, Relation: kind, Direction: "in", Depth: 1, Limit: 100, ExcludeTests: exclude})
				if len(res.Matches) != 1 {
					t.Fatalf("unexpected focus: %+v", res.Matches)
				}
				return res.Matches[0].Incoming
			}
			if edges := incoming("TESTS", false); len(edges) != 1 || edges[0].Endpoint.FilePath != tt.spec || len(incoming("TESTS", true)) != 0 {
				t.Fatalf("expected one removable spec edge, got %+v", edges)
			}
			all := incoming("CALLS", false)
			production := []neighborEdge{}
			for _, e := range all {
				if e.Endpoint.FilePath != tt.spec {
					production = append(production, e)
				}
			}
			if len(production) == 0 || len(all) != len(production)+1 {
				t.Fatalf("want production callers and a single spec call: %+v", all)
			}
			impact := func(exclude bool) []impactEntry {
				return buildImpactResponseOnDisk(snap, impactFlags{Symbol: tt.symbol, Depth: 1, Limit: 100, ExcludeTests: exclude}).Callers.Entries
			}
			callers := impact(false)
			var kept []impactEntry
			for _, e := range callers {
				if e.Relation == "TESTS" {
					t.Fatalf("coverage became caller: %+v", e)
				}
				if e.Endpoint.FilePath != tt.spec {
					kept = append(kept, e)
				}
			}
			if filtered := impact(true); len(kept) == 0 || len(callers) != len(kept)+1 || !reflect.DeepEqual(filtered, kept) {
				t.Fatalf("impact callers: got %+v; want production subset of %+v", filtered, callers)
			}
			if got := incoming("CALLS", true); !reflect.DeepEqual(got, production) {
				t.Fatalf("production callers changed: got %+v, want %+v", got, production)
			}
		})
	}
}
