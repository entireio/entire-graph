package sem

import (
	"slices"
	"testing"
)

// Some fixtures use synthetic lookup keys that differ from the symbol IDs.
func testSearchSymbolIndex(entries map[string]SymbolRecord) *searchSymbolIndex {
	index := &searchSymbolIndex{rows: make([]SymbolRecord, 0, len(entries)), byID: make(map[string]int, len(entries))}
	for key, symbol := range entries {
		index.byID[key] = len(index.rows)
		index.rows = append(index.rows, symbol)
	}
	return index
}

func TestSearchSymbolIndexPreservesLastWriteAcrossFileSorting(t *testing.T) {
	rows := []SymbolRecord{
		{ID: "duplicate", FilePath: "a", StartLine: 30},
		{ID: "a", FilePath: "a", StartLine: 10, EndLine: 12},
		{ID: "duplicate", FilePath: "a", StartLine: 10, EndLine: 11},
		{ID: "b2", FilePath: "b", StartLine: 20},
		{ID: "b1", FilePath: "b", StartLine: 1},
		{ID: "shared", FilePath: "c", StartLine: 20},
		{ID: "shared", FilePath: "d", StartLine: 11},
		{ID: "c", FilePath: "c", StartLine: 1},
	}
	want := make(map[string]SymbolRecord)
	for _, row := range rows {
		want[row.ID] = row
	}
	groups, err := searchSymbolGroups(t.Context(), rows)
	if err != nil {
		t.Fatal(err)
	}
	index, err := indexSearchSymbols(t.Context(), rows, groups)
	if err != nil {
		t.Fatal(err)
	}
	for path, order := range map[string][]string{"a": {"duplicate", "a", "duplicate"}, "b": {"b1", "b2"}, "c": {"c", "shared"}} {
		var got []string
		for _, row := range groups[path] {
			got = append(got, row.ID)
		}
		if !slices.Equal(got, order) {
			t.Fatalf("group %s = %v, want %v", path, got, order)
		}
	}
	if groups["a"][0].StartLine != 10 || &groups["b"][0] != &rows[3] {
		t.Fatal("duplicate ordering or in-place sorting of the unique run changed")
	}
	if _, found := index.lookup("missing"); found {
		t.Fatal("missing symbol unexpectedly found")
	}
	for row := range index.all {
		expect, exists := want[row.ID]
		got, ok := index.lookup(row.ID)
		if !exists || !ok || row.StartLine != expect.StartLine || row.FilePath != expect.FilePath || got.StartLine != expect.StartLine || got.FilePath != expect.FilePath {
			t.Fatalf("unexpected winner for %q: lookup %+v, iteration %+v, expected %+v", row.ID, got, row, expect)
		}
		delete(want, row.ID)
	}
	if len(want) != 0 {
		t.Fatalf("missing rows: %v", want)
	}
}
