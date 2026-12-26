package sem

import (
	"os"
	"slices"
	"testing"
)

func TestGoCompositeLiterals(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("testdata/go-composites")); err != nil {
		t.Fatal(err)
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Profile: profile, Worktree: true})
			if err != nil {
				t.Fatal(err)
			}
			if len(snap.Header.PartialFailures) != 0 {
				t.Fatalf("unexpected partial failures: %v", snap.Header.PartialFailures)
			}
			names := map[string]string{}
			for _, s := range snap.Symbols {
				names[s.ID] = s.FilePath + ":" + s.Kind + ":" + s.QualifiedName
			}
			var declarations []string
			for _, s := range snap.Symbols {
				if s.Language != "Go" {
					continue
				}
				decl := names[s.ID]
				if s.ContainerID != "" {
					decl += " in " + names[s.ContainerID]
				}
				declarations = append(declarations, decl)
			}
			slices.Sort(declarations)
			if want := []string{
				"despatch/batch.go:field:Batch.First in despatch/batch.go:type:Batch",
				"despatch/batch.go:type:Batch",
				"despatch/pack.go:field:Item.Weight in despatch/pack.go:type:Item",
				"despatch/pack.go:function:Empty",
				"despatch/pack.go:function:Prepare",
				"despatch/pack.go:function:Weigh",
				"despatch/pack.go:method:Form.Print in despatch/pack.go:type:Form",
				"despatch/pack.go:method:Item.Pack in despatch/pack.go:type:Item",
				"despatch/pack.go:type:Flags",
				"despatch/pack.go:type:Form in despatch/pack.go:function:Prepare",
				"despatch/pack.go:type:Item",
				"despatch/pack.go:type:Slots in despatch/pack.go:function:Prepare",
				"despatch/pack.go:variable:Initial",
				"stock/item.go:field:Item.Weight in stock/item.go:type:Item",
				"stock/item.go:type:Item",
			}; !slices.Equal(declarations, want) {
				t.Errorf("Go declarations got %v, want %v", declarations, want)
			}
			var got, want []string
			// Prepare itself also constructs Flags. Check where each written
			// name lands even when a misplaced site could join an existing edge.
			lines := map[string]int{
				"despatch/pack.go Flags":                   27,
				"despatch/pack.go:type:Slots Flags":        28,
				"despatch/pack.go:method:Form.Print Flags": 29,
				"despatch/pack.go:function:Prepare Stack":  31,
				"despatch/pack.go:function:Prepare Flags":  32,
			}
			for _, r := range snap.Relations {
				if r.Type != "CONSTRUCTS" {
					continue
				}
				from := names[r.FromID]
				if r.FromID == snap.Header.RepoKey+":file:despatch/pack.go" {
					from = "despatch/pack.go"
				}
				got = append(got, from+" -> "+names[r.ToID]+" "+r.Resolution)
				if profile == ProfileFull {
					if len(r.Evidence) != 1 || r.Evidence[0].Kind != "composite_literal" {
						t.Errorf("missing literal evidence: %+v", r)
					} else if e := r.Evidence[0]; lines[from+" "+e.Detail] != 0 {
						key := from + " " + e.Detail
						if e.FilePath != "despatch/pack.go" || e.StartLine != lines[key] || e.EndLine != lines[key] {
							t.Errorf("%s: got %+v, want pack.go line %d", key, e, lines[key])
						}
						delete(lines, key)
					}
				} else if len(r.Evidence) != 0 {
					t.Errorf("unexpected evidence: %+v", r)
				}
			}
			if profile == ProfileFull && len(lines) != 0 {
				t.Errorf("missing local declaration sites: %v", lines)
			}
			if profile != ProfileSyntaxOnly {
				want = []string{
					"despatch/pack.go -> despatch/pack.go:type:Flags exact",
					"despatch/pack.go -> stock/item.go:type:Item import_resolved",
					"despatch/pack.go:function:Prepare -> despatch/pack.go:type:Flags exact",
					"despatch/pack.go:function:Prepare -> despatch/pack.go:type:Slots exact",
					"despatch/pack.go:function:Weigh -> despatch/pack.go:type:Item exact",
					"despatch/pack.go:method:Form.Print -> despatch/pack.go:type:Flags exact",
					"despatch/pack.go:method:Item.Pack -> despatch/batch.go:type:Batch package",
					"despatch/pack.go:method:Item.Pack -> stock/item.go:type:Item import_resolved",
					"despatch/pack.go:type:Slots -> despatch/pack.go:type:Flags exact",
				}
			}
			slices.Sort(got)
			if !slices.Equal(got, want) {
				t.Errorf("CONSTRUCTS got %v, want %v", got, want)
			}
		})
	}
	t.Run("search", func(t *testing.T) {
		// Use the budget sweep's corpus and control ceiling with ordinary
		// per-file limits. Callers construct the type passed to Settle.
		response, err := SearchRepository(t.Context(), refitCodeCorpus(t), "test", "settle the amber ledger vessel count", SearchOptions{
			Worktree: true, Profile: ProfileFast, MaxContextBytes: 5030,
		})
		if err != nil {
			t.Fatal(err)
		}
		var head []string
		for _, result := range response.Results[:min(searchEnclosureHeadRanks, len(response.Results))] {
			head = append(head, result.SymbolName)
		}
		if len(head) == 0 || head[0] != "Settle" || !slices.Contains(head, "AmberLedger") {
			t.Fatalf("want Settle first and AmberLedger in the protected head, got %v", head)
		}
	})
}
