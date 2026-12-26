package cli

import (
	"encoding/json"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestRustVerilogModuleNeighbors(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "cpu.v", "module cpu; endmodule\n")
	write(t, repo, "board.sv", "module board; cpu u_cpu(); endmodule\n")
	out := runValueRefCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "cpu", "--direction", "in", "--relation", "CONSTRUCTS", "--format", "json")
	var response neighborResponse
	if err := json.Unmarshal([]byte(out), &response); err != nil || len(response.Matches) != 1 || len(response.Matches[0].Incoming) != 1 || response.Matches[0].Incoming[0].Endpoint.Name != "board" {
		t.Fatalf("module neighbors: %v, %s", err, out)
	}
}
