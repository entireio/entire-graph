package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"regexp"
	"testing"
)

func TestQueryGraphRanking(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "one.go", "package sample\nfunc Caller() int { /* flux vortex */ return Callee() }\n")
	write(t, repo, "two.go", "package sample\nfunc Callee() int { /* flux vortex */ return 42 }\n")
	run := func(format, query string, extra ...string) ([]byte, []byte) {
		t.Helper()
		var out, stderr bytes.Buffer
		args := []string{"query", "--repo", repo, "--format", format, "--query", query, "--no-cache"}
		if err := Run(t.Context(), Options{Stdout: &out, Stderr: &stderr}, append(args, extra...)); err != nil {
			t.Fatal(err)
		}
		return out.Bytes(), stderr.Bytes()
	}
	if _, _, err := parseSearchFlags([]string{"--ranking", "unknown"}); err == nil {
		t.Fatal("invalid ranking accepted")
	}
	// Remove only varying clock readings, preserving even field order.
	clocks := regexp.MustCompile(`("[a-z_]+_latency_ms":)[0-9]+|[0-9]+ms`)
	for _, format := range []string{"json", "ndjson", "text", "agent"} {
		defaultBytes, _ := run(format, "flux vortex")
		if format == "text" {
			golden, err := os.ReadFile("testdata/query-current.golden")
			if err != nil {
				t.Fatal(err)
			}
			if !bytes.Equal(defaultBytes, golden) {
				t.Fatalf("default text differs from testdata/query-current.golden: %s", defaultBytes)
			}
		}
		current, _ := run(format, "flux vortex", "--ranking", "current")
		if !bytes.Equal(clocks.ReplaceAll(defaultBytes, []byte("$1")), clocks.ReplaceAll(current, []byte("$1"))) || bytes.Contains(current, []byte(`"ranking"`)) {
			t.Fatalf("current differs from default in %s: %s, %s", format, defaultBytes, current)
		}
		graph, _ := run(format, "flux vortex", "--ranking", "graph")
		if bytes.Contains(graph, []byte(`"combined"`)) != (format == "json") {
			t.Fatalf("unexpected component visibility in %s: %s", format, graph)
		}
		if format == "json" && (!json.Valid(graph) || !bytes.Contains(graph, []byte(`"transitions":2`))) {
			t.Fatalf("missing graph diagnostics: %s", graph)
		}
	}
	graph, _ := run("json", "Callee", "--ranking", "graph")
	var data struct {
		Results []struct {
			SymbolName string `json:"symbol_name"`
		} `json:"results"`
		Stats struct {
			Ranking *struct {
				Fallback    string
				Transitions int
			} `json:"ranking"`
		} `json:"stats"`
	}
	if err := json.Unmarshal(graph, &data); err != nil || len(data.Results) == 0 || data.Results[0].SymbolName != "Callee" || data.Stats.Ranking == nil || data.Stats.Ranking.Fallback != "" || data.Stats.Ranking.Transitions == 0 {
		t.Fatalf("expected a pinned exact hit and an active rerank: %s (%v)", graph, err)
	}
}
