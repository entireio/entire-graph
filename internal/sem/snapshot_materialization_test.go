package sem

import (
	"os"
	"reflect"
	"sort"
	"strings"
	"testing"
)

func TestSnapshotRelationLessMatchesConcatenation(t *testing.T) {
	longID := strings.Repeat("module:path/to/source.go:", 8)
	records := []RelationRecord{
		{},
		{Type: "CALLS"},
		{Type: "CALLS", FromID: "Foo", ToID: "z"},
		{Type: "CALLS", FromID: "FooBar", ToID: "a"},
		{Type: "CALLS", FromID: "FooB", ToID: "ara"},
		{Type: "CALLS_", FromID: "z", ToID: "a"},
		{Type: "CALLS", FromID: "z", ToID: "a"},
		{Type: "CALLS", FromID: longID, ToID: "Ω"},
		{Type: "CALLS", FromID: longID + "Ω"},
		{Type: "CALLS", FromID: longID + "Ω", ToID: "\x00"},
	}
	key := func(r RelationRecord) string { return r.Type + r.FromID + r.ToID }
	for i := range records {
		for j := range records {
			if snapshotRelationLess(&records[i], &records[j]) != (key(records[i]) < key(records[j])) {
				t.Fatalf("incorrect order of records %d and %d", i, j)
			}
		}
	}
}

// Exercise the accumulating sink separately from public stream parity.
// Private parser metadata, nil slices and the emitted symbol order must
// survive materialization, even when the evidence index shares the array.
func TestRustMaterializedRecordsMatchStream(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to compare materialized records")
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := writeProviderParallelFixture(t)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			var symbols []SymbolRecord
			var relations []RelationRecord
			err := StreamSnapshot(t.Context(), repo, "test", opts, func(record any) error {
				switch r := record.(type) {
				case SymbolRecord:
					symbols = append(symbols, r)
				case RelationRecord:
					relations = append(relations, r)
				}
				return nil
			})
			if err != nil {
				t.Fatal(err)
			}
			sort.Slice(relations, func(i, j int) bool {
				a, b := relations[i], relations[j]
				return a.Type+a.FromID+a.ToID < b.Type+b.FromID+b.ToID
			})
			got, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			if len(symbols) == 0 || !reflect.DeepEqual(symbols, got.Symbols) {
				t.Fatalf("materialized symbols differ from stream (%d vs %d)", len(got.Symbols), len(symbols))
			}
			if len(relations) == 0 || !reflect.DeepEqual(relations, got.Relations) {
				t.Fatalf("materialized relations differ from stream (%d vs %d)", len(got.Relations), len(relations))
			}
		})
	}
}
