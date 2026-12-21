package cli

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Only the fields used by the checked-in trail prompt runners. The platform
// validates the full document in entire-api/internal/runnerconfig.
type checkedInRunner struct {
	ID      string `json:"id"`
	Enabled *bool  `json:"enabled"`
	Scope   string `json:"scope"`
	Select  struct {
		TriggerTypes []string `json:"trigger_types"`
	} `json:"select"`
	Prompt struct {
		Template string `json:"template"`
	} `json:"prompt"`
	Output struct {
		Adapter      string `json:"adapter"`
		ResultType   string `json:"result_type"`
		TrailField   string `json:"trail_field"`
		TrailMonitor *struct {
			Key       string `json:"key"`
			Label     string `json:"label"`
			ValueType string `json:"value_type"`
			Polarity  string `json:"polarity"`
		} `json:"trail_monitor"`
	} `json:"output"`
	TrailsReview struct {
		Enabled bool `json:"enabled"`
	} `json:"trails_review"`
}

// File-based runners may be retired together (#388). Skip that case
// explicitly, but never turn an unreadable or malformed config into a skip.
func loadEnabledTrailRunners(t *testing.T) []checkedInRunner {
	t.Helper()
	dir := filepath.Join("..", "..", ".entire", "runners")
	entries, err := os.ReadDir(dir)
	if errors.Is(err, os.ErrNotExist) {
		t.Skip("no file-based trail runners")
	}
	if err != nil {
		t.Fatal(err)
	}
	var runners []checkedInRunner
	files := 0
	for _, entry := range entries {
		if entry.IsDir() || filepath.Ext(entry.Name()) != ".json" {
			continue
		}
		files++
		raw, err := os.ReadFile(filepath.Join(dir, entry.Name()))
		if err != nil {
			t.Fatal(err)
		}
		var runner checkedInRunner
		if err := json.Unmarshal(raw, &runner); err != nil {
			t.Fatalf("%s: %v", entry.Name(), err)
		}
		if runner.ID+".json" != entry.Name() || runner.Enabled == nil {
			t.Fatalf("%s must declare a matching id and an explicit enabled flag", entry.Name())
		}
		if *runner.Enabled && runner.Scope == "trail" {
			runners = append(runners, runner)
		}
	}
	if len(runners) == 0 {
		t.Skipf("no enabled trail runners in %d runner files", files)
	}
	return runners
}

func TestEveryEnabledTrailRunnerFiresOnAPush(t *testing.T) {
	t.Parallel()
	for _, r := range loadEnabledTrailRunners(t) {
		// The platform retired body writeback. Markdown summaries can
		// still be requested via the API as standalone results.
		if r.ID == "trail-summary" {
			if !slices.Equal(r.Select.TriggerTypes, []string{"api"}) || r.Output.TrailField != "" ||
				r.Output.Adapter != "markdown" || r.Output.ResultType != "trail_summary" {
				t.Errorf("%s must remain an API-only Markdown result without body writeback", r.ID)
			}
			continue
		}
		if !slices.Contains(r.Select.TriggerTypes, "push") {
			t.Errorf("%s never selects push: %v", r.ID, r.Select.TriggerTypes)
		}
	}
}

// SelectEventLaunch in entire-api/internal/runnerconfig/launch.go accepts
// push-triggered prompt runners that publish a review or a readable monitor.
// A trail_field alone no longer qualifies (ErrBodyOnlyOutputRetired).
func TestEveryPushTriggeredRunnerCarriesFirstClassTrailOutput(t *testing.T) {
	t.Parallel()
	checked := 0
	for _, r := range loadEnabledTrailRunners(t) {
		if !slices.Contains(r.Select.TriggerTypes, "push") {
			continue
		}
		checked++
		out := r.Output
		monitor := out.TrailMonitor != nil && (out.Adapter == "json" || out.Adapter == "last_json_line")
		if r.TrailsReview.Enabled {
			if out.Adapter != "last_json_line" || out.ResultType != "code_review_comments" {
				t.Errorf("%s requests review without a code review output", r.ID)
			}
		} else if !monitor || strings.TrimSpace(out.ResultType) == "" {
			t.Errorf("%s needs a result type and a monitor on a JSON-capable adapter", r.ID)
		}
	}
	if checked == 0 {
		t.Skip("no push-triggered runners")
	}
}

// The last line is each monitor prompt's example object. Decode it so a
// nested page summary or a quoted key in prose cannot satisfy the contract.
func TestEveryTrailMonitorRunnerPromptAsksForTheValueItDeclares(t *testing.T) {
	t.Parallel()
	checked := 0
	for _, r := range loadEnabledTrailRunners(t) {
		m := r.Output.TrailMonitor
		if m == nil {
			continue
		}
		checked++
		prompt := strings.TrimSpace(r.Prompt.Template)
		example := prompt[strings.LastIndexByte(prompt, '\n')+1:]
		// Percent prompts use this unquoted numeric placeholder.
		example = strings.ReplaceAll(example, "<number 0-100>", "50")
		var fields map[string]json.RawMessage
		if err := json.Unmarshal([]byte(example), &fields); err != nil {
			t.Errorf("%s needs a final JSON example: %v", r.ID, err)
			continue
		}

		// runneroutput.MonitorResult accepts value or the type-specific
		// key, and reads the rationale from rationale or summary.
		key := map[string]string{"percent": "score", "size": "size", "boolean": "boolean"}[m.ValueType]
		if key == "" || (fields["value"] == nil && fields[key] == nil) {
			t.Errorf("%s has no recognized %q monitor value", r.ID, m.ValueType)
		}
		if fields["rationale"] == nil && fields["summary"] == nil {
			t.Errorf("%s is missing a top-level rationale or summary", r.ID)
		}
		if m.ValueType == "size" {
			allowed := []string{"small", "medium", "large"}
			raw := fields["value"]
			if raw == nil {
				raw = fields["size"]
			}
			var exampleSize string
			if json.Unmarshal(raw, &exampleSize) != nil || !slices.Contains(allowed, exampleSize) {
				t.Errorf("%s must show a valid size in its example", r.ID)
			}
			for _, size := range allowed {
				if !strings.Contains(prompt, size) {
					t.Errorf("%s omits size %q", r.ID, size)
				}
			}
		}
	}
	if checked == 0 {
		t.Skip("no enabled trail monitors")
	}
}

func TestSemanticDiffRunnerKeepsNarrativeAndMonitor(t *testing.T) {
	t.Parallel()
	for _, r := range loadEnabledTrailRunners(t) {
		if r.ID != "trail-semantic-diff" {
			continue
		}
		out := r.Output
		m := out.TrailMonitor
		if out.Adapter != "last_json_line" || out.ResultType != "trail_semantic_diff" ||
			m == nil || m.Key != "blast_radius" || m.Label != "Blast radius" || m.ValueType != "size" || m.Polarity != "lower_is_better" {
			t.Fatal("semantic diff must keep its narrative and publish a Blast radius size monitor")
		}
		prompt := r.Prompt.Template
		for _, required := range []string{"git merge-base", "entire graph diff --repo . --base <merge-base> --head HEAD --json", "Textual diff only:", "dependents_count", `"pages":`} {
			if !strings.Contains(prompt, required) {
				t.Errorf("semantic diff prompt is missing %q", required)
			}
		}
		return
	}
	t.Fatal("missing enabled trail-semantic-diff runner")
}
