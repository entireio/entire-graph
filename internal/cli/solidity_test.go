package cli

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestRustSolidityHealth(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("semantic Solidity requires the Rust companion")
	}
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Test")
	git(t, repo, "config", "user.email", "test@example.com")
	dir := filepath.Join("..", "sem", "testdata", "langmatrix", "solidity")
	files, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, file := range files {
		data, err := os.ReadFile(filepath.Join(dir, file.Name()))
		if err != nil {
			t.Fatal(err)
		}
		write(t, repo, file.Name(), string(data))
	}
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "Solidity fixture")
	var response healthResponse
	out := runValueRefCommand(t, repo, "health", "--cache-dir", t.TempDir(), "--json")
	if err := json.Unmarshal([]byte(out), &response); err != nil {
		t.Fatal(err)
	}
	h := response.Completeness.Health
	if h.Status != "ok" || h.SourceFiles != len(files) || len(response.PartialFailures) != 0 {
		t.Fatalf("Solidity health: %s", out)
	}
}
