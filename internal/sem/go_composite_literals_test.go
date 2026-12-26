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
				"despatch/pack.go:function:Weigh",
				"despatch/pack.go:method:Item.Pack in despatch/pack.go:type:Item",
				"despatch/pack.go:type:Item",
				"despatch/pack.go:variable:Initial",
				"stock/item.go:field:Item.Weight in stock/item.go:type:Item",
				"stock/item.go:type:Item",
			}; !slices.Equal(declarations, want) {
				t.Errorf("Go declarations got %v, want %v", declarations, want)
			}
			var got, want []string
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
					}
				} else if len(r.Evidence) != 0 {
					t.Errorf("unexpected evidence: %+v", r)
				}
			}
			if profile != ProfileSyntaxOnly {
				want = []string{
					"despatch/pack.go -> stock/item.go:type:Item import_resolved",
					"despatch/pack.go:function:Weigh -> despatch/pack.go:type:Item exact",
					"despatch/pack.go:method:Item.Pack -> despatch/batch.go:type:Batch package",
					"despatch/pack.go:method:Item.Pack -> stock/item.go:type:Item import_resolved",
				}
			}
			slices.Sort(got)
			if !slices.Equal(got, want) {
				t.Errorf("CONSTRUCTS got %v, want %v", got, want)
			}
		})
	}
}
