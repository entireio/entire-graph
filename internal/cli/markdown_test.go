package cli

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func TestRustMarkdownReferencesAndSectionDefinition(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Markdown references require the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "ledger.go", "package ledger\nfunc LedgerAdd() {}\n")
	write(t, repo, "guide.md", "# Start\nIntro\n## Usage\nSee `LedgerAdd` and [details](docs/ref.mdx#débits).\n# Next\n")
	write(t, repo, "docs/ref.mdx", "# Reference\n## Débits\n`LedgerAdd`\n")
	for symbol, want := range map[string]string{"LedgerAdd": "Débits,Usage", "Débits": "Usage"} {
		out := runValueRefCommand(t, repo, "neighbors", "--repo", repo, "--symbol", symbol, "--direction", "in", "--relation", "X-ENTIRE:REFERENCES", "--format", "json")
		var response neighborResponse
		if err := json.Unmarshal([]byte(out), &response); err != nil || len(response.Matches) != 1 {
			t.Fatalf("neighbors %s: %v, %s", symbol, err, out)
		}
		var names []string
		for _, edge := range response.Matches[0].Incoming {
			names = append(names, edge.Endpoint.Name)
		}
		if strings.Join(names, ",") != want {
			t.Errorf("neighbors %s = %v, want %s", symbol, names, want)
		}
	}
	out := runValueRefCommand(t, repo, "def", "--repo", repo, "--file", "guide.md", "Start")
	if !strings.Contains(out, "guide.md:1-4") || !strings.Contains(out, "See `LedgerAdd`") || strings.Contains(out, "# Next") {
		t.Fatalf("wrong section span: %s", out)
	}
}
