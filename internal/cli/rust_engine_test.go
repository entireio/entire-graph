package cli

import (
	"bytes"
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func engineFixtureRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Engine Test")
	git(t, repo, "config", "user.email", "engine@example.invalid")
	write(t, repo, "package.json", "{\"version\":\"1.2.3\"}\n")
	write(t, repo, "caller.go", "package sample\nfunc Caller() int { return Callee() }\n")
	write(t, repo, "callee.go", "package sample\nfunc Callee() int { return 1 }\n")
	write(t, repo, "src/app.ts", "export function render(text: string) { return text.trim() }\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "base")
	write(t, repo, "callee.go", "package sample\nfunc Callee() int { return 2 }\n")
	git(t, repo, "commit", "-qam", "change\n\nEntire-Checkpoint: abcdef123456")
	return repo
}

func engineCommands() [][]string {
	return [][]string{
		{"snapshot", "--format", "ndjson", "--profile", "full"},
		{"snapshot", "--format", "compact-ndjson", "--profile", "fast"},
		{"snapshot", "--format", "scip", "--worktree"},
		{"symbols", "--format", "ndjson", "--profile", "syntax-only"},
		{"edges", "--format", "ndjson", "--relation", "CALLS"},
		{"diff", "--json", "--base", "HEAD~1", "--head", "HEAD"},
		{"commit", "--json", "HEAD"},
		{"checkpoint", "--json", "abcdef123456"},
	}
}

func runEngineCommand(t *testing.T, repo, engine string, args []string) ([]byte, []byte, error) {
	t.Helper()
	t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
	// Each invocation starts cold, so a matching cache entry cannot mask
	// a broken provider or a change to the selected engine's output.
	var out, diagnostics bytes.Buffer
	err := Run(t.Context(), Options{
		Version: "engine-test",
		Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
		Stdout:  &out,
		Stderr:  &diagnostics,
	}, args)
	return out.Bytes(), diagnostics.Bytes(), err
}

func TestRustEngineRequiresCompanion(t *testing.T) {
	repo := engineFixtureRepo(t)
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing-companion"))
	// A retired engine setting cannot restore a fallback.
	out, _, err := runEngineCommand(t, repo, "go", []string{"symbols", "--worktree"})
	if err == nil || !strings.Contains(err.Error(), "missing-companion") || len(out) != 0 {
		t.Fatalf("retired selector bypassed the missing companion guard: %v, output = %q", err, out)
	}
	for _, args := range engineCommands() {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			{
				const engine = "rust"

				out, _, err := runEngineCommand(t, repo, engine, args)
				if err == nil || !strings.Contains(err.Error(), "missing-companion") || len(out) != 0 {
					t.Fatalf("missing Rust companion produced %d bytes, error = %v", len(out), err)
				}
			}
		})
	}
}

func TestRustEngineCLIDialects(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "typed.luau", "function keep() end\nlocal x: number = 42\n")
	write(t, repo, "broken.luau", "function keep() end\nlocal x: = 42\n")
	write(t, repo, "lib.metal", "void target() {}\nvoid caller() { target(); }\n")
	write(t, repo, "chip.v", "module chip(input a); endmodule\n")
	out, stderr, err := runEngineCommand(t, repo, "", []string{"snapshot", "--worktree", "--no-cache", "--profile", "full"})
	if err != nil {
		t.Fatalf("snapshot: %v, stderr = %s", err, stderr)
	}
	var summary sem.SnapshotSummary
	var kept, verilog, call bool
	for _, record := range decodeNativeSnapshotRecords(t, out) {
		switch r := record.(type) {
		case sem.FileRecord:
			verilog = verilog || r.Path == "chip.v" && r.Language == "Verilog"
		case sem.SymbolRecord:
			kept = kept || r.FilePath == "typed.luau" && r.Name == "keep" && r.Language == "Lua"
		case sem.RelationRecord:
			call = call || r.Type == "CALLS" && r.Resolution == "exact" && strings.HasSuffix(r.ToID, ":C++:lib.metal:function:target")
		case sem.SnapshotSummary:
			summary = r
		}
	}
	if !kept || !verilog || !call {
		t.Fatalf("missing recovered Luau function, Verilog classification or Metal call in %s", out)
	}
	// Valid Luau is read through its projection onto Lua; invalid Luau
	// still reports its syntax error.
	if f := summary.PartialFailures; len(f) != 1 || f[0].FilePath != "broken.luau" || f[0].Code != "E_PARSE_ERROR" {
		t.Fatalf("unexpected dialect failures: %+v", f)
	}
}

func TestDefaultEngineCommands(t *testing.T) {
	repo := engineFixtureRepo(t)
	for _, args := range engineCommands() {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			got, diag, err := runEngineCommand(t, repo, "", args)
			if err != nil || len(got) == 0 {
				t.Fatalf("command returned %d bytes, error = %v, stderr = %s", len(got), err, diag)
			}
			if slices.Contains(args, "--json") && (!json.Valid(got) || !bytes.Contains(got, []byte("Callee"))) {
				t.Fatalf("missing Callee change: %s", got)
			}
			if slices.Contains(args, "scip") && !json.Valid(diag) {
				t.Fatalf("missing SCIP omission note: %s", diag)
			}
		})
	}
}
