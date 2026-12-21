package cli

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Project agents handle reviews and scores. Semantic diff still needs the
// file runner to deliver the narrative and the size in one result.
func TestSemanticDiffRunnerKeepsNarrativeAndMonitor(t *testing.T) {
	t.Parallel()
	const id = "trail-semantic-diff"
	raw, err := os.ReadFile(filepath.Join("..", "..", ".entire", "runners", id+".json"))
	if err != nil {
		t.Fatal(err)
	}
	var runner struct {
		ID      string
		Enabled bool
		Scope   string
		Select  struct {
			TriggerTypes []string `json:"trigger_types"`
		}
		Prompt struct{ Template string }
		Output struct {
			Adapter    string
			ResultType string `json:"result_type"`
			Monitor    struct {
				Key       string
				Label     string
				ValueType string `json:"value_type"`
				Polarity  string
			} `json:"trail_monitor"`
		}
	}
	if err := json.Unmarshal(raw, &runner); err != nil {
		t.Fatal(err)
	}
	if runner.ID != id || !runner.Enabled || runner.Scope != "trail" {
		t.Fatalf("expected enabled trail runner %q", id)
	}
	for _, trigger := range []string{"push", "api"} {
		if !slices.Contains(runner.Select.TriggerTypes, trigger) {
			t.Errorf("missing %s trigger", trigger)
		}
	}
	out := runner.Output
	if out.Adapter != "last_json_line" || out.ResultType != "trail_semantic_diff" {
		t.Errorf("expected semantic diff on the last JSON line, got %+v", out)
	}
	m := out.Monitor
	if m.Key != "blast_radius" || m.ValueType != "size" || m.Polarity != "lower_is_better" || strings.TrimSpace(m.Label) == "" {
		t.Errorf("invalid blast radius monitor: %+v", m)
	}

	// Decode the prompt's example as the adapter would. A nested page
	// summary alone cannot supply the monitor's rationale.
	prompt := strings.TrimSpace(runner.Prompt.Template)
	line := prompt[strings.LastIndexByte(prompt, '\n')+1:]
	var example struct {
		Title, Summary, Size string
		Pages                []struct {
			Sections []struct{ Files []string }
		}
	}
	if err := json.Unmarshal([]byte(line), &example); err != nil {
		t.Fatalf("last line of semantic diff example: %v", err)
	}
	if strings.TrimSpace(example.Summary) == "" || !slices.Contains([]string{"small", "medium", "large"}, example.Size) {
		t.Error("example must include a top-level summary and a valid size")
	}
	if strings.TrimSpace(example.Title) == "" || len(example.Pages) == 0 ||
		len(example.Pages[0].Sections) == 0 || len(example.Pages[0].Sections[0].Files) == 0 {
		t.Error("example must include a titled narrative with a page, section and changed path")
	}
}
