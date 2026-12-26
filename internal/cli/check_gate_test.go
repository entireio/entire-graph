package cli

import (
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	toml "github.com/pelletier/go-toml/v2"
)

// miseTask is the part of a mise task definition the check-gate guard reads.
type miseTask struct {
	Depends []string          `toml:"depends"`
	Env     map[string]string `toml:"env"`
	Run     any               `toml:"run"`
}

func loadMiseTasks(t *testing.T) map[string]miseTask {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join("..", "..", "mise.toml"))
	if err != nil {
		t.Fatalf("read mise.toml: %v", err)
	}
	var cfg struct {
		Tasks map[string]miseTask `toml:"tasks"`
	}
	if err := toml.Unmarshal(raw, &cfg); err != nil {
		t.Fatalf("parse mise.toml: %v", err)
	}
	return cfg.Tasks
}

func (task miseTask) commands() []string {
	switch run := task.Run.(type) {
	case string:
		return []string{run}
	case []any:
		out := make([]string, 0, len(run))
		for _, cmd := range run {
			if s, ok := cmd.(string); ok {
				out = append(out, s)
			}
		}
		return out
	}
	return nil
}

// The CI parity and opt-in assertions target the full variant of the gate.
// Also check the local variant here so the opt-in rule covers both gates.
func closure(t *testing.T, tasks map[string]miseTask, gate string) []string {
	t.Helper()
	local := taskClosure(t, tasks, gate)
	full := taskClosure(t, tasks, gate+":full")
	const runner = "go run scripts/go-test-tiers.go "
	if !slices.Contains(local, "test:local") || !slices.Equal(tasks["test:local"].commands(), []string{runner + "local"}) {
		t.Errorf("%s must run the local Go tier", gate)
	}
	for _, name := range local {
		for _, cmd := range tasks[name].commands() {
			if strings.HasPrefix(cmd, "go test ") || (name != "test:local" && strings.HasPrefix(cmd, runner)) {
				t.Errorf("%s includes a non-local Go test command %q", gate, cmd)
			}
		}
	}
	for _, name := range full {
		for _, cmd := range tasks[name].commands() {
			if strings.HasPrefix(cmd, runner) {
				t.Errorf("%s:full repeats part of the plain suite with %q", gate, cmd)
			}
		}
	}
	return full
}

// taskClosure returns root and every task it depends on, transitively.
func taskClosure(t *testing.T, tasks map[string]miseTask, root string) []string {
	t.Helper()
	seen := map[string]bool{}
	var walk func(string)
	walk = func(name string) {
		if seen[name] {
			return
		}
		task, ok := tasks[name]
		if !ok {
			t.Fatalf("mise task %q is referenced but not defined", name)
		}
		seen[name] = true
		for _, dep := range task.Depends {
			walk(dep)
		}
	}
	walk(root)
	names := make([]string, 0, len(seen))
	for name := range seen {
		names = append(names, name)
	}
	slices.Sort(names)
	return names
}

// ciGoTest is one `go test` step of .github/workflows/test.yml and the mise
// command that runs the same arguments. CI's steps run under sh; mise runs
// inline tasks under cmd on Windows, where single quotes stay literal and ^ and
// | are special outside double quotes, so the mise form double-quotes its
// patterns.
type ciGoTest struct {
	ci, mise   string
	experiment string // the step's GOEXPERIMENT; "" when it sets none
}

// CI runs the full suite through the native shard harness. Its workflow
// contract pins the aggregate, verifier and package timeout. Only the
// supplemental tests below still appear as literal go test steps.
const localFullSuite = "go test -timeout 30m ./..."

var ciGoTests = []ciGoTest{
	{
		ci:   "go test -race -count=1 -timeout 25m -run '^TestLookupsAnswerIdenticallyFromSidecarAndFullLoad$' ./internal/cli",
		mise: `go test -race -count=1 -timeout 25m -run "^TestLookupsAnswerIdenticallyFromSidecarAndFullLoad$" ./internal/cli`,
	},
	{
		ci:         "go test -count=1 -run 'Cache|EncodeCacheValue' ./internal/sem",
		mise:       `go test -count=1 -run "Cache|EncodeCacheValue" ./internal/sem`,
		experiment: "nojsonv2",
	},
}

// workflowGoTestProblems reports where a workflow's Go test steps differ from
// tests. Every non-comment line that mentions `go test` must be exactly one
// listed `run:` line, so a new step, a `run: |` block or a changed command
// fails instead of going unnoticed. GOEXPERIMENT may appear only in an inline
// `env` on the line before a listed step that sets it, so a job, workflow or
// block-form env cannot change a step unseen.
func workflowGoTestProblems(workflow string, tests []ciGoTest) []string {
	var problems []string
	lines := strings.Split(workflow, "\n")
	seen := map[string]bool{}
	allowedEnv := map[int]bool{}
	for n, raw := range lines {
		line := strings.TrimSpace(raw)
		if strings.HasPrefix(line, "#") || !strings.Contains(line, "go test") {
			continue
		}
		cmd, _ := strings.CutPrefix(strings.TrimPrefix(line, "- "), "run: ")
		i := slices.IndexFunc(tests, func(test ciGoTest) bool { return test.ci == cmd })
		if i < 0 {
			problems = append(problems, fmt.Sprintf("line %d is not a listed go test step: %s", n+1, line))
			continue
		}
		seen[cmd] = true
		if want := tests[i].experiment; want != "" {
			if n == 0 || strings.TrimSpace(lines[n-1]) != "env: { GOEXPERIMENT: "+want+" }" {
				problems = append(problems, fmt.Sprintf("line %d: the step must set env: { GOEXPERIMENT: %s } on the line before", n+1, want))
			} else {
				allowedEnv[n-1] = true
			}
		}
	}
	for n, raw := range lines {
		line := strings.TrimSpace(raw)
		// A step's name is only a label; anything else naming GOEXPERIMENT
		// may set it.
		label := strings.HasPrefix(strings.TrimPrefix(line, "- "), "name:")
		if strings.Contains(line, "GOEXPERIMENT") && !strings.HasPrefix(line, "#") && !label && !allowedEnv[n] {
			problems = append(problems, fmt.Sprintf("line %d sets GOEXPERIMENT outside a listed step: %s", n+1, line))
		}
	}
	for _, test := range tests {
		if !seen[test.ci] {
			problems = append(problems, fmt.Sprintf("listed step %q is not in the workflow", test.ci))
		}
	}
	return problems
}

// TestCheckRunsTheGoTestsCIRunsAndNoMore pins `check:full` to the Go test
// steps CI runs. The full suite under -race outlasts the 30-minute package
// limit on an 8-core machine, so it must stay the opt-in `test:race` task and
// out of the gate.
func TestCheckRunsTheGoTestsCIRunsAndNoMore(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", ".github", "workflows", "test.yml"))
	if err != nil {
		t.Fatalf("read test workflow: %v", err)
	}
	for _, problem := range workflowGoTestProblems(string(raw), ciGoTests) {
		t.Errorf(".github/workflows/test.yml: %s", problem)
	}

	tasks := loadMiseTasks(t)
	local := map[string]string{}
	for _, name := range closure(t, tasks, "check") {
		for _, cmd := range tasks[name].commands() {
			if strings.HasPrefix(cmd, "go test ") {
				local[cmd] = tasks[name].Env["GOEXPERIMENT"]
			}
		}
	}
	if experiment, ok := local[localFullSuite]; !ok || experiment != "" {
		t.Errorf("check must run %q with the default GOEXPERIMENT", localFullSuite)
	}
	delete(local, localFullSuite)
	for _, test := range ciGoTests {
		experiment, ok := local[test.mise]
		if !ok {
			t.Errorf("CI runs %q but `mise run check` does not run %q", test.ci, test.mise)
			continue
		}
		if experiment != test.experiment {
			t.Errorf("%q: check sets GOEXPERIMENT=%q, CI sets %q", test.mise, experiment, test.experiment)
		}
		delete(local, test.mise)
	}
	for cmd := range local {
		t.Errorf("`mise run check` runs %q, which CI does not", cmd)
	}
}

func TestWorkflowGoTestProblemsFailsClosed(t *testing.T) {
	tests := []ciGoTest{
		{ci: "go test ./..."},
		{ci: "go test -run 'X|Y' ./internal/sem", experiment: "nojsonv2"},
	}
	good := `jobs:
  test:
    steps:
      # go test in a comment is ignored
      - run: go test ./...
      - name: fallback (GOEXPERIMENT=nojsonv2)
        env: { GOEXPERIMENT: nojsonv2 }
        run: go test -run 'X|Y' ./internal/sem
`
	if problems := workflowGoTestProblems(good, tests); len(problems) != 0 {
		t.Fatalf("problems for the matching workflow: %q", problems)
	}
	for name, workflow := range map[string]string{
		"block run": good + "      - run: |\n          go test ./internal/cli\n",
		"new step":  good + "      - run: go test ./internal/cli\n",
		"missing":   "steps:\n  - run: go test ./...\n",
		"block env": strings.Replace(good, "env: { GOEXPERIMENT: nojsonv2 }", "env:\n          GOEXPERIMENT: nojsonv2", 1),
		"job env":   strings.Replace(good, "  test:\n", "  test:\n    env: { GOEXPERIMENT: boringcrypto }\n", 1),
		"no env":    strings.Replace(good, "        env: { GOEXPERIMENT: nojsonv2 }\n", "", 1),
		"run env":   good + "      - run: |\n          export GOEXPERIMENT=boringcrypto\n",
	} {
		if len(workflowGoTestProblems(workflow, tests)) == 0 {
			t.Errorf("%s: no problem reported", name)
		}
	}
}

// TestCheckGoTestsArePortable keeps the mise forms free of what sh and cmd
// read differently: single quotes, and ^ or | outside double quotes.
func TestCheckGoTestsArePortable(t *testing.T) {
	for _, test := range ciGoTests {
		outside := test.mise
		for {
			start := strings.IndexByte(outside, '"')
			if start < 0 {
				break
			}
			end := strings.IndexByte(outside[start+1:], '"')
			if end < 0 {
				t.Fatalf("%q: unterminated double quote", test.mise)
			}
			outside = outside[:start] + outside[start+1+end+1:]
		}
		if strings.ContainsAny(outside, "'^|&<>%") {
			t.Errorf("%q has characters sh and cmd read differently outside double quotes", test.mise)
		}
		if strings.ReplaceAll(strings.ReplaceAll(test.ci, "'", ""), `"`, "") != strings.ReplaceAll(test.mise, `"`, "") {
			t.Errorf("mise form %q does not pass the same arguments as CI's %q", test.mise, test.ci)
		}
	}
}

func TestFullRaceSuiteStaysOptIn(t *testing.T) {
	tasks := loadMiseTasks(t)
	race, ok := tasks["test:race"]
	if !ok {
		t.Fatal("mise task test:race is missing")
	}
	if cmds := race.commands(); len(cmds) != 1 || !strings.Contains(cmds[0], "-race") || !strings.HasSuffix(cmds[0], "./...") {
		t.Fatalf("test:race runs %q, want the whole suite under -race", cmds)
	}
	if slices.Contains(closure(t, tasks, "check"), "test:race") {
		t.Error("check depends on test:race; the full race run must stay opt-in")
	}
}
