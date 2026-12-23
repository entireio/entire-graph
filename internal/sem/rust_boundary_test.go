package sem

import (
	"context"
	"errors"
	"testing"
)

func TestRustBoundaryIndexMatchesFullRecords(t *testing.T) {
	file := FileRecord{Path: "src/α:β.ts", ID: "file:src/α:β.ts", Language: "TypeScript"}
	const (
		id       = "repo:TypeScript:src/α:β.ts:method:API.send"
		overload = id + "#sig:123#2"
		external = "external:route:POST /send"
	)
	rows := []SymbolRecord{
		{ID: id, FilePath: file.Path, Language: file.Language, QualifiedName: "API.send", StartLine: 1, EndLine: 3},
		// The ordinary ID index keeps the last occurrence in a file.
		{ID: id, FilePath: file.Path, Language: file.Language, QualifiedName: "API.send", StartLine: 4, EndLine: 8, Signature: "send(data)"},
		{ID: overload, FilePath: file.Path, Language: file.Language, QualifiedName: "API.send", StartLine: 9, EndLine: 11, Signature: "send()"},
		{ID: "opaque", FilePath: file.Path, Language: "Other", QualifiedName: "different", StartLine: 12, EndLine: 14, Signature: "different()"},
		{ID: "a:b:c:", FilePath: file.Path, Language: file.Language, QualifiedName: "empty suffix"},
	}
	full, files := recordIndexes([]FileRecord{file}, map[string][]SymbolRecord{file.Path: rows}, nil)
	compact := make(rustBoundaryIndex)
	if err := compact.add(t.Context(), &file, rows); err != nil {
		t.Fatal(err)
	}
	want := boundarySource{
		FilePath: file.Path, StartLine: 4, EndLine: 8, Signature: "send(data)",
		Language: file.Language, SourceSymbol: "API.send",
	}
	if got, ok := compact.lookup(id); !ok || got != want {
		t.Fatalf("duplicate lookup = %+v, %v, want %+v", got, ok, want)
	}
	for _, source := range []string{id, overload, "opaque", "a:b:c:", file.ID, "missing", id + "X", "other:TypeScript:src/α:β.ts:method:API.send"} {
		for _, kind := range []string{"HANDLES_ROUTE", "HTTP_CALLS", "CONFIGURES", "CALLS"} {
			r := RelationRecord{FromID: source, ToID: external, Type: kind, Reason: "boundary"}
			for range 2 {
				want := externalRecordFor(r, external, full, files, nil)
				got := externalRecordFor(r, external, nil, files, compact)
				if got != want {
					t.Errorf("%s %q -> %q: got %+v, want %+v", kind, r.FromID, r.ToID, got, want)
				}
				r.FromID, r.ToID = r.ToID, r.FromID
			}
		}
	}
}

func TestRustBoundaryIndexCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	index := make(rustBoundaryIndex)
	err := index.add(ctx, &FileRecord{}, []SymbolRecord{{ID: "id"}})
	if !errors.Is(err, context.Canceled) || len(index) != 0 {
		t.Fatalf("cancelled lookup construction: err=%v groups=%d", err, len(index))
	}
}
