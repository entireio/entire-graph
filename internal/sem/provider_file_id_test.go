package sem

import (
	"testing"
	"unsafe"
)

func TestDefinitionsReuseCanonicalFileID(t *testing.T) {
	const repo, path = "repo", "pkg/definitions.go"
	records := []SymbolRecord{
		{ID: "one", FilePath: path},
		{ID: "elsewhere", FilePath: "other.go"},
		{ID: "two", FilePath: path},
	}
	byFile := map[string][]SymbolRecord{path: records}
	compact := map[string][]structuralSymbol{path: compactStructuralSymbols(records)}
	for _, file := range []FileRecord{
		{Path: path, ID: fileID(repo, path)},
		{Path: path, ID: "synthetic"},
		{Path: path},
	} {
		for _, mode := range []string{"compact", "structural"} {
			t.Run(mode+"/"+file.ID, func(t *testing.T) {
				var edges []RelationRecord
				emit := func(edge RelationRecord) {
					if edge.Type == "DEFINES" {
						edges = append(edges, edge)
					}
				}
				files := []FileRecord{file}
				switch mode {
				case "compact":
					emitStructuralRelationsCompact(repo, files, compact, nil, emit)
				case "structural":
					emitStructuralRelations(repo, files, byFile, nil, emit)

				}
				if len(edges) != len(records) {
					t.Fatalf("got %d definitions, want %d", len(edges), len(records))
				}
				for i, edge := range edges {
					if edge.FromID != fileID(repo, records[i].FilePath) || edge.ToID != records[i].ID {
						t.Fatalf("wrong definition for %q: %+v", records[i].ID, edge)
					}
				}
				if unsafe.StringData(edges[0].FromID) != unsafe.StringData(edges[2].FromID) {
					t.Fatal("definitions for one file retained distinct source IDs")
				}
				if file.ID == edges[0].FromID && unsafe.StringData(edges[0].FromID) != unsafe.StringData(file.ID) {
					t.Fatal("definitions copied an existing canonical file ID")
				}
			})
		}
	}
}

func TestCompanionDefinitionsUseCanonicalFileID(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "definitions.go", "package p\nfunc One(){}\nfunc Two(){}\n")
	for _, profile := range []Profile{ProfileFast, ProfileFull} {
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		want := map[string]bool{}
		for _, s := range snap.Symbols {
			want[s.ID] = true
		}
		if len(want) < 2 || len(snap.Files) != 1 {
			t.Fatalf("%s: missing declarations", profile)
		}
		for _, r := range snap.Relations {
			if r.Type != "DEFINES" {
				continue
			}
			if r.FromID != snap.Files[0].ID || !want[r.ToID] {
				t.Fatalf("%s: %+v", profile, r)
			}
			delete(want, r.ToID)
		}
		if len(want) != 0 {
			t.Fatalf("%s: missing definitions %v", profile, want)
		}
	}
}
