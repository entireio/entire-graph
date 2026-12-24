package cli

import (
	"bufio"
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

// closure returns root and every task it depends on, transitively.
func closure(t *testing.T, tasks map[string]miseTask, root string) []string {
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

// ciGoTestCommands returns the `go test` command of every step in the test
// workflow, with the GOEXPERIMENT value its step sets ("" when none).
func ciGoTestCommands(t *testing.T) map[string]string {
	t.Helper()
	f, err := os.Open(filepath.Join("..", "..", ".github", "workflows", "test.yml"))
	if err != nil {
		t.Fatalf("open test workflow: %v", err)
	}
	defer f.Close()
	out := map[string]string{}
	experiment := ""
	scanner := bufio.NewScanner(f)
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if strings.HasPrefix(line, "- ") {
			// A new step: an env set on an earlier step does not carry over.
			experiment = ""
			line = strings.TrimPrefix(line, "- ")
		}
		if strings.HasPrefix(line, "env:") && strings.Contains(line, "GOEXPERIMENT:") {
			value := line[strings.Index(line, "GOEXPERIMENT:")+len("GOEXPERIMENT:"):]
			experiment = strings.Trim(strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(value), "}")), `"'`)
		}
		if cmd, ok := strings.CutPrefix(line, "run: go test "); ok {
			out["go test "+cmd] = experiment
		}
	}
	if err := scanner.Err(); err != nil {
		t.Fatalf("scan test workflow: %v", err)
	}
	return out
}

// TestCheckRunsTheGoTestsCIRunsAndNoMore pins `mise run check` to the Go test
// commands CI runs. The full suite under -race outlasts the 30-minute package
// limit on an 8-core machine, so it must stay the opt-in `test:race` task and
// out of the gate.
func TestCheckRunsTheGoTestsCIRunsAndNoMore(t *testing.T) {
	tasks := loadMiseTasks(t)
	ci := ciGoTestCommands(t)
	if len(ci) == 0 {
		t.Fatal("found no go test step in .github/workflows/test.yml")
	}

	local := map[string]string{}
	for _, name := range closure(t, tasks, "check") {
		for _, cmd := range tasks[name].commands() {
			if strings.HasPrefix(cmd, "go test ") {
				local[cmd] = tasks[name].Env["GOEXPERIMENT"]
			}
		}
	}

	for cmd, experiment := range ci {
		got, ok := local[cmd]
		if !ok {
			t.Errorf("CI runs %q but `mise run check` does not", cmd)
			continue
		}
		if got != experiment {
			t.Errorf("%q: check sets GOEXPERIMENT=%q, CI sets %q", cmd, got, experiment)
		}
	}
	for cmd := range local {
		if _, ok := ci[cmd]; !ok {
			t.Errorf("`mise run check` runs %q, which CI does not", cmd)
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
	if _, ok := tasks["test:ci"]; ok {
		t.Error("mise task test:ci still exists; it was renamed test:race")
	}
	if slices.Contains(closure(t, tasks, "check"), "test:race") {
		t.Error("check depends on test:race; the full race run must stay opt-in")
	}
}
