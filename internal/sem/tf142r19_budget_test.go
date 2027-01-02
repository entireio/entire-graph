package sem

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"testing"
)

// Interrupt a large schema while the companion is streaming its declarations.
// A stopped consumer must never receive later symbols or a complete summary.
func TestTF142R19GraphQLOperationRootAliasScanStopsMidSymbol(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	var source strings.Builder
	source.WriteString("schema { query: RootQuery }\ntype RootQuery {\n")
	for i := range stopPollStride*3 + 5 {
		fmt.Fprintf(&source, "field%d: String\n", i)
	}
	source.WriteString("}\n")
	writeFile(t, repo, "schema.graphql", source.String())
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	fields := 0
	err := StreamSnapshot(ctx, repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}, func(record any) error {
		if ctx.Err() != nil {
			t.Fatal("stream continued after cancellation")
		}
		if sym, ok := record.(SymbolRecord); ok && sym.Kind == "graphql_schema_field" {
			fields++
			if fields == 2 {
				cancel()
				return ctx.Err()
			}
		}
		return nil
	})
	if fields != 2 || !errors.Is(err, context.Canceled) {
		t.Fatalf("fields=%d err=%v", fields, err)
	}
}
