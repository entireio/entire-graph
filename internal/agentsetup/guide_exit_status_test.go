package agentsetup

import (
	"strings"
	"testing"
)

// TestGraphGuidesTreatExitTwoAndThreeAsAnswers pins the exit-status paragraph in every
// guide that includes Graph. query, def, neighbors and impact exit 2 on a miss and 3 on
// an ambiguous name after printing the answer; a harness shows that as an error, and the
// fallback rule then sends an agent that follows it word for word to grep instead of
// picking a candidate or narrowing.
func TestGraphGuidesTreatExitTwoAndThreeAsAnswers(t *testing.T) {
	t.Parallel()

	required := []string{
		"Exit status 2 or 3 from query, def, neighbors or impact is an answer, not a failure",
		"Exit 2 means nothing matched exactly: pick one of the printed candidates or rephrase.",
		"Exit 3 means a name has several definitions: rerun with --file, --line or --kind to pick one.",
		"Only another non-zero status is a failed query.",
	}
	for key, guide := range AllGuides() {
		flat := strings.Join(strings.Fields(guide), " ")
		if !strings.Contains(key, "graph") {
			// Brain-only guides name no Graph verb, so the paragraph has nothing to qualify.
			if strings.Contains(flat, "Exit status 2 or 3") {
				t.Errorf("%s: Brain-only guide carries the Graph exit-status paragraph", key)
			}
			continue
		}
		for _, want := range required {
			if !strings.Contains(flat, want) {
				t.Errorf("%s: guide lost %q", key, want)
			}
		}
		// The paragraph qualifies the fallback rule, so it must come before it.
		exitAt := strings.Index(flat, "Exit status 2 or 3")
		fallbackAt := strings.Index(flat, "If a Graph or Brain query fails")
		if strings.HasPrefix(key, "strict:") {
			fallbackAt = strings.Index(flat, "Do not silently substitute source inspection")
		}
		if exitAt < 0 || fallbackAt < 0 || exitAt > fallbackAt {
			t.Errorf("%s: exit-status paragraph does not precede the fallback rule (exit=%d fallback=%d)", key, exitAt, fallbackAt)
		}
	}
}
