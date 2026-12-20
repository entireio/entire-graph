package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func engineComparisonRepo(t *testing.T) string {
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
	repo := engineComparisonRepo(t)
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing-companion"))
	// A missing companion must not interfere with a Go-only installation
	// or prevent a rollback to the Go engine.
	args := []string{"symbols", "--worktree"}
	for _, engine := range []string{"", "go"} {
		out, _, err := runEngineCommand(t, repo, engine, args)
		if err != nil || !bytes.Contains(out, []byte("Callee")) {
			t.Fatalf("engine %q failed without companion: %v, output = %q", engine, err, out)
		}
	}
	for _, args := range engineCommands() {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			out, _, err := runEngineCommand(t, repo, "rust", args)
			if err == nil || !strings.Contains(err.Error(), "missing-companion") || len(out) != 0 {
				t.Fatalf("missing Rust companion produced %d bytes, error = %v", len(out), err)
			}
		})
	}
}

func TestRustEngineCLIParity(t *testing.T) {
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to the built companion")
	}
	repo := engineComparisonRepo(t)
	for _, args := range engineCommands() {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			want, wantErr, err := runEngineCommand(t, repo, "go", args)
			if err != nil || len(want) == 0 {
				t.Fatalf("Go command returned %d bytes, error = %v, stderr = %s", len(want), err, wantErr)
			}
			if slices.Contains(args, "--json") && (!json.Valid(want) || !bytes.Contains(want, []byte("Callee"))) {
				t.Fatalf("missing Callee change in Go reference: %s", want)
			}
			if slices.Contains(args, "scip") && !json.Valid(wantErr) {
				t.Fatalf("missing SCIP omission note in Go reference: %s", wantErr)
			}
			got, gotErr, err := runEngineCommand(t, repo, "rust", args)
			if err != nil {
				t.Fatalf("Rust command failed: %v, stderr = %s", err, gotErr)
			}
			check := func(stream string, goBytes, rustBytes []byte) {
				t.Helper()
				if bytes.Equal(goBytes, rustBytes) {
					return
				}
				i := 0
				for i < min(len(goBytes), len(rustBytes)) && goBytes[i] == rustBytes[i] {
					i++
				}
				t.Errorf("%s differs at byte %d: Go %q Rust %q", stream, i,
					goBytes[i:min(i+100, len(goBytes))], rustBytes[i:min(i+100, len(rustBytes))])
			}
			check("stdout", want, got)
			check("stderr", wantErr, gotErr)
		})
	}
}
