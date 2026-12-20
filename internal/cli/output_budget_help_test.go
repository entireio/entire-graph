package cli

import (
	"bytes"
	"strings"
	"testing"
)

func TestStreamingHelpWarnsAboutStalledReader(t *testing.T) {
	for _, name := range []string{"snapshot", "symbols", "edges"} {
		var out bytes.Buffer
		renderCommandHelp(&out, name)
		if !strings.Contains(out.String(), "stalled stdout reader") || !strings.Contains(out.String(), "without its summary") {
			t.Errorf("%s help missing output warning", name)
		}
	}
}

func TestAnalysisBudgetHelpExplainsStalledOutput(t *testing.T) {
	for _, name := range []string{"commit", "diff"} {
		var out bytes.Buffer
		renderCommandHelp(&out, name)
		for _, want := range []string{"--max-seconds", "W_ANALYSIS_BUDGET_EXCEEDED", "Output writes can outlast", "interrupt the command"} {
			if !strings.Contains(out.String(), want) {
				t.Errorf("%s help missing %q", name, want)
			}
		}
	}
}
