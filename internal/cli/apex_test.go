package cli

import (
	"encoding/json"
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestRustApexTriggerHandler(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Apex requires the Rust companion")
	}
	repo := t.TempDir()
	if err := os.CopyFS(repo, os.DirFS("../sem/testdata/langmatrix/apex")); err != nil {
		t.Fatal(err)
	}
	out := runValueRefCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "applyChanges", "--direction", "in", "--relation", "CALLS", "--format", "json")
	var response neighborResponse
	if err := json.Unmarshal([]byte(out), &response); err != nil || len(response.Matches) != 1 {
		t.Fatalf("neighbors: %v, %s", err, out)
	}
	incoming := response.Matches[0].Incoming
	if len(incoming) != 1 || incoming[0].Endpoint.Name != "AccountChange" {
		t.Fatalf("expected AccountChange to call applyChanges, got %s", out)
	}
}
