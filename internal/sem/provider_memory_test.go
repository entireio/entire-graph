package sem

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// BenchmarkProviderTypeResolution includes extraction and companion transport.
// Every signature references the final type in the file.
func BenchmarkProviderTypeResolution(b *testing.B) {
	const functions = 1024
	repo := b.TempDir()
	var src strings.Builder
	for i := range functions {
		fmt.Fprintf(&src, "function F%d(x: Zzz): Zzz {return x}\n", i)
	}
	src.WriteString("interface Zzz { value: string }\n")
	if err := os.WriteFile(filepath.Join(repo, "a.ts"), []byte(src.String()), 0600); err != nil {
		b.Fatal(err)
	}
	b.ReportAllocs()
	for b.Loop() {
		snap, err := BuildProviderSnapshotWithOptions(b.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, Workers: 1})
		if err != nil {
			b.Fatal(err)
		}
		counts := map[string]int{}
		for _, r := range snap.Relations {
			counts[r.Type]++
		}
		for _, kind := range []string{"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"} {
			if counts[kind] != functions {
				b.Fatalf("%s: %d, want %d", kind, counts[kind], functions)
			}
		}
	}
}

func TestProviderIndexesShareRecordsWithoutOverwritingNeighbors(t *testing.T) {
	files := []FileRecord{{ID: "file:a", Path: "a"}}
	records := []SymbolRecord{
		{ID: "one", Name: "repeat"},
		{ID: "two", Name: "unique"},
		{ID: "three", Name: "repeat"},
	}
	byID, filesByID := recordIndexes(files, map[string][]SymbolRecord{"a": records}, nil)
	if filesByID["file:a"] != &files[0] || byID["one"] != &records[0] || byID["three"] != &records[2] {
		t.Fatal("the evidence index copied records")
	}
	index := map[string][]SymbolRecord{}
	for i := range records {
		indexSymbolName(index, records, i)
	}
	if got := index["unique"]; len(got) != 1 || cap(got) != 1 || &got[0] != &records[1] {
		t.Fatalf("want a bounded view of the unique record, got %+v", got)
	}
	if got := index["repeat"]; len(got) != 2 || got[0].ID != "one" || got[1].ID != "three" || records[1].ID != "two" {
		t.Fatalf("duplicate bucket %+v corrupted original order or neighbors in %+v", got, records)
	}
}

func TestProviderSignatureRelationsOrderAndStop(t *testing.T) {
	// Two files share the same type name. The first local type declaration
	// wins, even with a non-type of that name and a second declaration.
	records := map[string][]SymbolRecord{}
	for _, path := range []string{"b.ts", "a.ts"} {
		records[path] = []SymbolRecord{
			{FilePath: path, ID: "fn:" + path, Name: "Fn", Language: "TypeScript", Kind: "function", Signature: "function Fn(t: T): T"},
			{FilePath: path, ID: "var:" + path, Name: "T", Kind: "variable"},
			{FilePath: path, ID: "type:" + path, Name: "T", Kind: "interface"},
			{FilePath: path, ID: "second:" + path, Name: "T", Kind: "interface"},
		}
	}
	want := []string{
		"USES_TYPE a.ts", "USES_TYPE b.ts",
		"PARAM_TYPE a.ts", "RETURNS_TYPE a.ts",
		"PARAM_TYPE b.ts", "RETURNS_TYPE b.ts",
	}
	for limit := 1; limit <= len(want); limit++ {
		count := 0
		emitSignatureRelations(func() bool { return count >= limit }, records, nil, nil, resolveProfile(ProfileFull), func(r RelationRecord) {
			if count >= limit || len(r.Evidence) != 1 {
				t.Fatalf("unexpected edge at %d with limit %d: %+v", count, limit, r)
			}
			path := r.Evidence[0].FilePath
			if r.Type+" "+path != want[count] || r.FromID != "fn:"+path || r.ToID != "type:"+path || r.Resolution != "exact" {
				t.Fatalf("edge %d = %+v, want %q pointing to the first local type", count, r, want[count])
			}
			count++
		})
		if count != limit {
			t.Fatalf("got %d edges, want %d", count, limit)
		}
	}
}

func TestProviderSignatureQualifiedImportOverridesLocalType(t *testing.T) {
	from := SymbolRecord{ID: "f", FilePath: "a.go", Language: "Go"}
	local := &SymbolRecord{ID: "T", FilePath: from.FilePath, Name: "T", Kind: "type", Language: "Go"}
	types := map[string]*SymbolRecord{"T": local}
	qualified := map[string][]string{"T": {"example.test/missing"}}
	if got, _, _, _, ok := resolveTypeReference("T", from, types, nil, nil, qualified); ok {
		t.Fatalf("unresolved qualified import captured a local type: %+v", got)
	}
}

func TestResolveContainerAcrossFilesPrefersNearestUniqueType(t *testing.T) {
	local := &SymbolRecord{FilePath: "pkg/a.go"}
	peer := &SymbolRecord{FilePath: "pkg/b.go"}
	other := &SymbolRecord{FilePath: "elsewhere/a.go"}
	for _, tc := range []struct {
		name       string
		candidates []*SymbolRecord
		want       *SymbolRecord
	}{
		{"missing", nil, nil},
		{"unique workspace", []*SymbolRecord{other}, other},
		{"unique directory", []*SymbolRecord{other, peer}, peer},
		{"local beats ambiguous directory", []*SymbolRecord{peer, peer, local}, local},
		{"ambiguous file", []*SymbolRecord{local, peer, local}, nil},
		{"ambiguous directory", []*SymbolRecord{peer, other, peer}, nil},
		{"ambiguous workspace", []*SymbolRecord{other, other}, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			index := map[string][]*SymbolRecord{"T": tc.candidates}
			if got := resolveContainerAcrossFiles("T", "pkg/a.go", index); got != tc.want {
				t.Fatalf("got %p, want original record %p", got, tc.want)
			}
		})
	}
}
