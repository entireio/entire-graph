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

const goEvidenceBudgetCaseEnv = "EG_GO_EVIDENCE_BUDGET_CASE"
const goEvidenceBudgetResultPrefix = "EG_GO_EVIDENCE_BUDGET_RESULT="
const goNormalizationBudgetCaseEnv = "EG_GO_NORMALIZATION_BUDGET_CASE"
const goNormalizationBudgetResultPrefix = "EG_GO_NORMALIZATION_BUDGET_RESULT="

type goEvidenceBudgetResult struct {
	Known         bool `json:"known"`
	ReturnedBytes int  `json:"returned_bytes"`
}

type goNormalizationBudgetResult struct {
	Case            string `json:"case"`
	InputBytes      int    `json:"input_bytes"`
	Known           bool   `json:"known"`
	NormalizedBytes int    `json:"normalized_bytes"`
}

func goEvidenceBudgetWithin(t *testing.T) goEvidenceBudgetResult {
	t.Helper()
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	command := exec.CommandContext(ctx, executable,
		"-test.run=^TestGoEvidenceKeyBudgetChild$", "-test.count=1", "-test.timeout=4s")
	command.Env = []string{goEvidenceBudgetCaseEnv + "=1", "GOMAXPROCS=1", "GOGC=50"}
	for _, key := range []string{"SystemRoot", "WINDIR", "SystemDrive", "PATH", "PATHEXT", "TEMP", "TMP", "TMPDIR"} {
		if value, ok := os.LookupEnv(key); ok {
			command.Env = append(command.Env, key+"="+value)
		}
	}
	command.WaitDelay = 250 * time.Millisecond
	output, err := command.CombinedOutput()
	if ctx.Err() != nil {
		t.Fatalf("n11 grouped-type fixture exceeded the external 5s deadline; owned child killed and waited: %v", ctx.Err())
	}
	if err != nil {
		t.Fatalf("n11 grouped-type child failed: %v\n%s", err, output)
	}
	for _, line := range strings.Split(string(output), "\n") {
		encoded, ok := strings.CutPrefix(line, goEvidenceBudgetResultPrefix)
		if !ok {
			continue
		}
		var result goEvidenceBudgetResult
		if err := json.Unmarshal([]byte(encoded), &result); err != nil {
			t.Fatalf("invalid n11 grouped-type child result: %v", err)
		}
		return result
	}
	t.Fatalf("n11 grouped-type child emitted no result: %s", output)
	return goEvidenceBudgetResult{}
}

func TestGoEvidenceKeyBudgetRejectsFixedGroupedExpansion(t *testing.T) {
	result := goEvidenceBudgetWithin(t)
	if result.Known || result.ReturnedBytes != 0 {
		t.Fatalf("n11 grouped expansion must be unknown with an empty key, got %+v", result)
	}
}

func goNormalizationBudgetWithin(t *testing.T, name string) goNormalizationBudgetResult {
	t.Helper()
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	command := exec.CommandContext(ctx, executable,
		"-test.run=^TestGoSignatureNormalizationBudgetChild$", "-test.count=1", "-test.timeout=4s")
	command.Env = []string{goNormalizationBudgetCaseEnv + "=" + name, "GOMAXPROCS=1", "GOGC=50"}
	for _, key := range []string{"SystemRoot", "WINDIR", "SystemDrive", "PATH", "PATHEXT", "TEMP", "TMP", "TMPDIR"} {
		if value, ok := os.LookupEnv(key); ok {
			command.Env = append(command.Env, key+"="+value)
		}
	}
	command.WaitDelay = 250 * time.Millisecond
	output, err := command.CombinedOutput()
	if ctx.Err() != nil {
		t.Fatalf("grouped-normalization fixture exceeded the external 5s deadline; owned child killed and waited: %v", ctx.Err())
	}
	if err != nil {
		t.Fatalf("grouped-normalization child failed: %v\n%s", err, output)
	}
	for _, line := range strings.Split(string(output), "\n") {
		encoded, ok := strings.CutPrefix(line, goNormalizationBudgetResultPrefix)
		if !ok {
			continue
		}
		var result goNormalizationBudgetResult
		if err := json.Unmarshal([]byte(encoded), &result); err != nil {
			t.Fatalf("invalid grouped-normalization child result: %v", err)
		}
		return result
	}
	t.Fatalf("grouped-normalization child emitted no result: %s", output)
	return goNormalizationBudgetResult{}
}

func TestGoSignatureNormalizationBudgetRejectsGroupedJoinBeforeAllocation(t *testing.T) {
	const preRepairExpandedBytes = 1_049_091
	for _, name := range []string{"params", "results"} {
		t.Run(name, func(t *testing.T) {
			result := goNormalizationBudgetWithin(t, name)
			if result.Known || result.NormalizedBytes != 0 {
				t.Fatalf("%s grouped normalization must be unknown with empty output; pre-repair output was %d bytes, got %+v",
					name, preRepairExpandedBytes, result)
			}
		})
	}
}
