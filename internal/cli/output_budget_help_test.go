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
		if strings.Contains(out.String(), "--max-seconds") {
			t.Errorf("%s help advertises an unsupported analysis budget", name)
		}
		for _, want := range []string{"stalled stdout reader", "Resume reading", "Ctrl+C", "without its final summary is incomplete"} {
			if !strings.Contains(out.String(), want) {
				t.Errorf("%s help missing %q", name, want)
			}
		}
	}
}

func TestAnalysisBudgetHelpExplainsStalledOutput(t *testing.T) {
	for _, name := range []string{"commit", "diff", "analyze"} {
		var out bytes.Buffer
		renderCommandHelp(&out, name)
		for _, want := range []string{"--max-seconds", "W_ANALYSIS_BUDGET_EXCEEDED", "Output writes can outlast", "block output indefinitely", "Resume reading", "Ctrl+C"} {
			if !strings.Contains(out.String(), want) {
				t.Errorf("%s help missing %q", name, want)
			}
		}
	}
}
