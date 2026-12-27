package cli

import (
	"encoding/json"
	"strings"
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

func TestRustVerilogModulePortsAndImpact(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "adder.v", "module adder32(input [31:0] a, b, output [31:0] sum); assign sum = a + b; endmodule\n")
	write(t, repo, "top.v", "module top(input [31:0] x, y, output [31:0] result); adder32 u_add(x, y, result); endmodule\n")
	out := runValueRefCommand(t, repo, "symbols", "--repo", repo, "--worktree", "--format", "ndjson")
	symbols := map[string]sem.SymbolRecord{}
	dec := json.NewDecoder(strings.NewReader(out))
	for dec.More() {
		var symbol sem.SymbolRecord
		if err := dec.Decode(&symbol); err != nil {
			t.Fatal(err)
		}
		if symbol.Kind != "" {
			symbols[symbol.QualifiedName] = symbol
		}
	}
	top := symbols["top"]
	if top.ID == "" || len(symbols) != 9 {
		t.Fatalf("expected two modules, six ports and one instance: %s", out)
	}
	for name, signature := range map[string]string{
		"top.x": "input [31:0] x", "top.y": "input [31:0] y", "top.result": "output [31:0] result",
	} {
		port := symbols[name]
		if port.Kind != "port" || port.ContainerID != top.ID || port.Signature != signature {
			t.Errorf("%s: got %+v, want %q on top", name, port, signature)
		}
	}
	if u := symbols["top.u_add"]; u.Kind != "instance" || u.ContainerID != top.ID {
		t.Errorf("expected top.u_add instance, got %+v", u)
	}

	out = runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "adder32", "--format", "json")
	var impact impactResponse
	if err := json.Unmarshal([]byte(out), &impact); err != nil {
		t.Fatal(err)
	}
	callers := impact.Callers
	if callers.Direct != 1 || len(callers.Entries) != 1 || callers.Entries[0].Endpoint.Name != "top" || callers.Entries[0].Relation != "CONSTRUCTS" {
		t.Fatalf("expected top to instantiate adder32 directly: %s", out)
	}
}

func TestRustVerilogNestedModuleImpact(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("requires Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "nested.sv", `module Outer;
  module Inner(input logic d); endmodule
  Inner child(1'b0);
endmodule
module Elsewhere; Inner unknown(); endmodule
`)
	out := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "Inner", "--format", "json")
	var impact impactResponse
	if err := json.Unmarshal([]byte(out), &impact); err != nil {
		t.Fatal(err)
	}
	callers := impact.Callers
	if callers.Direct != 1 || len(callers.Entries) != 1 || callers.Entries[0].Endpoint.Name != "Outer" || callers.Entries[0].Relation != "CONSTRUCTS" {
		t.Fatalf("only Outer can instantiate its nested Inner: %s", out)
	}
}
