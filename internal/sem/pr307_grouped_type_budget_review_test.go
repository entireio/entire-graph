package sem

import (
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"
)

// Independent, source-reviewed-only PR307 fixture for a90e732a. The actual
// goEvidenceTypeKey helper receives authored ASTs and a scope with no index or
// reader. No provider, product command, repository input, or model is used.
// The larger case is characterization, NOT a claimed universal output-size
// contract, infinite-loop reproduction, or assertion of a private budget value.
const review307GroupedCaseEnv = "EG_REVIEW307_GROUPED_CASE"
const review307GroupedResultPrefix = "EG_REVIEW307_GROUPED_RESULT="

type review307GroupedResult struct {
	Depth                 int  `json:"depth"`
	GroupedInputBytes     int  `json:"grouped_input_bytes"`
	SeparateInputBytes    int  `json:"separate_input_bytes"`
	GroupedKnown          bool `json:"grouped_known"`
	SeparateKnown         bool `json:"separate_known"`
	GroupedReturnedBytes  int  `json:"grouped_returned_bytes"`
	SeparateReturnedBytes int  `json:"separate_returned_bytes"`
	EqualWhenBothKnown    bool `json:"equal_when_both_known"`
}

func review307GroupedWithin(t *testing.T, name string) review307GroupedResult {
	t.Helper()
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	command := exec.CommandContext(ctx, executable,
		"-test.run=^TestReview307GroupedTypeChild$", "-test.count=1", "-test.timeout=4s")
	command.Env = []string{review307GroupedCaseEnv + "=" + name, "GOMAXPROCS=1", "GOGC=50"}
	// Preserve loader/temp essentials, including Windows DLL search through PATH.
	// Do not inherit credentials, product/session configuration, or other helper
	// modes, and never print environment values. The executable is absolute.
	for _, key := range []string{"SystemRoot", "WINDIR", "SystemDrive", "PATH", "PATHEXT", "TEMP", "TMP", "TMPDIR"} {
		if value, ok := os.LookupEnv(key); ok {
			command.Env = append(command.Env, key+"="+value)
		}
	}
	command.WaitDelay = 250 * time.Millisecond
	// CombinedOutput waits for/reaps this child on success, failure, or deadline.
	// Its selected body parses strings only and does not create descendants.
	output, err := command.CombinedOutput()
	if ctx.Err() != nil {
		t.Fatalf("grouped-type fixture exceeded the external 5s deadline; owned child killed and waited: %v", ctx.Err())
	}
	if err != nil {
		t.Fatalf("grouped-type child failed: %v\n%s", err, output)
	}
	for _, line := range strings.Split(string(output), "\n") {
		encoded, ok := strings.CutPrefix(line, review307GroupedResultPrefix)
		if !ok {
			continue
		}
		var result review307GroupedResult
		if err := json.Unmarshal([]byte(encoded), &result); err != nil {
			t.Fatalf("invalid grouped-type child result: %v", err)
		}
		return result
	}
	t.Fatalf("grouped-type child emitted no result: %s", output)
	return review307GroupedResult{}
}

func TestReview307GroupedTypeKeysAgreeForSmallEquivalentForms(t *testing.T) {
	// Parameter names and grouping do not change Go function type identity.
	// Catch losing ordinary evidence or giving these equivalent types different
	// keys. The two-level case is deliberately small, not a resource threshold.
	result := review307GroupedWithin(t, "small-equivalence")
	if !result.GroupedKnown || !result.SeparateKnown || !result.EqualWhenBothKnown {
		t.Fatalf("small equivalent function types did not retain matching evidence: %+v", result)
	}
}

func TestReview307GroupedTypeExpansionCharacterization(t *testing.T) {
	result := review307GroupedWithin(t, "bounded-expansion")
	if result.GroupedKnown && result.SeparateKnown && !result.EqualWhenBothKnown {
		t.Fatalf("equivalent known function types have different keys: %+v", result)
	}
	t.Logf("CHARACTERIZATION ONLY: %+v", result)
	t.Log("No output-size cap or required rejection is asserted. Unknown is permitted; returned bytes with known=false are not a complete evidence key. A pass alone does not prove resource containment.")
}
