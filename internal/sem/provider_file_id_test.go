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
		for _, mode := range []string{"compact", "structural", "fast", "full"} {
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
				default:
					read := func(string) (string, bool) { return "", false }
					forEachRelation(t.Context(), repo, files, byFile, read, nil, resolveProfile(Profile(mode)), 1, nil, emit, nil)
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
