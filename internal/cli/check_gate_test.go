package cli

import (
	"errors"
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

// posixArgs splits a command the way sh would for the simple commands CI's
// test steps use: single and double quotes, no expansion. Anything it cannot
// split without a shell (pipes, lists, redirections, substitutions, escapes) is
// an error, so a step it does not understand fails the guard instead of
// dropping out of the comparison.
func posixArgs(cmd string) ([]string, error) {
	var args []string
	var cur strings.Builder
	inArg := false
	for i := 0; i < len(cmd); i++ {
		c := cmd[i]
		switch {
		case c == ' ' || c == '\t':
			if inArg {
				args, inArg = append(args, cur.String()), false
				cur.Reset()
			}
			continue
		case c == '\'' || c == '"':
			end := strings.IndexByte(cmd[i+1:], c)
			if end < 0 {
				return nil, fmt.Errorf("unterminated %c quote", c)
			}
			quoted := cmd[i+1 : i+1+end]
			if c == '"' && (strings.ContainsAny(quoted, "`\\") || shExpandsDollar(quoted)) {
				return nil, errors.New("expansion or escape inside double quotes")
			}
			cur.WriteString(quoted)
			i += end + 1
		case strings.IndexByte("|&;<>()$`\\*?[#~", c) >= 0:
			return nil, fmt.Errorf("shell syntax %q outside quotes", c)
		default:
			cur.WriteByte(c)
		}
		inArg = true
	}
	if inArg {
		args = append(args, cur.String())
	}
	return args, nil
}

// shExpandsDollar reports whether sh would expand a $ in this double-quoted
// text. It treats every $ but a final one as an expansion; a $ right before the
// closing quote stays literal.
func shExpandsDollar(quoted string) bool {
	i := strings.IndexByte(quoted, '$')
	return i >= 0 && i < len(quoted)-1
}

// portableArgs splits a mise command so that the result is what both sh
// (mise's inline shell on Unix) and cmd (on Windows) hand to the program. Only
// double quotes quote in both. Single quotes, which cmd leaves literal, and
// characters either shell treats specially are errors.
func portableArgs(cmd string) ([]string, error) {
	if strings.ContainsAny(cmd, "'`\\%!") {
		return nil, errors.New("single quote, backtick, backslash, % or ! is not portable between sh and cmd")
	}
	var args []string
	var cur strings.Builder
	inArg := false
	for i := 0; i < len(cmd); i++ {
		c := cmd[i]
		switch {
		case c == ' ' || c == '\t':
			if inArg {
				args, inArg = append(args, cur.String()), false
				cur.Reset()
			}
			continue
		case c == '"':
			end := strings.IndexByte(cmd[i+1:], '"')
			if end < 0 {
				return nil, errors.New("unterminated double quote")
			}
			quoted := cmd[i+1 : i+1+end]
			if shExpandsDollar(quoted) {
				return nil, errors.New("$ inside double quotes is expanded by sh")
			}
			cur.WriteString(quoted)
			i += end + 1
		case strings.IndexByte("|&;<>()$^*?[#~", c) >= 0:
			return nil, fmt.Errorf("%q outside double quotes is special to sh or cmd", c)
		default:
			cur.WriteByte(c)
		}
		inArg = true
	}
	if inArg {
		args = append(args, cur.String())
	}
	return args, nil
}

// ciGoTest is one `go test` command in the test workflow.
type ciGoTest struct {
	command    string
	experiment string // the GOEXPERIMENT in scope for its step; "" when none
}

// envScope is an `env:` mapping owned by the YAML mapping at indent.
type envScope struct {
	indent     int
	experiment string
}

// scanWorkflowGoTests returns every `go test` command of a GitHub Actions
// workflow with the GOEXPERIMENT its step sees (workflow, job or step `env`,
// inline or block form). It reads single-line `run:` values and every line of
// a `run: |` or `run: >` block. Every other non-comment line that mentions
// `go test`, and any `go test` command that is not a plain command a shell-free
// split can read, is returned as a problem rather than skipped.
func scanWorkflowGoTests(workflow string) ([]ciGoTest, []string) {
	var found []ciGoTest
	var problems []string
	var scopes []envScope
	blockIndent, blockIsRun := -1, false // inside a block scalar owned by the key at blockIndent
	envIndent := -1                      // inside a block-form env owned by the key at envIndent

	experiment := func() string {
		for i := len(scopes) - 1; i >= 0; i-- {
			if scopes[i].experiment != "" {
				return scopes[i].experiment
			}
		}
		return ""
	}
	record := func(line int, cmd string) {
		if !strings.HasPrefix(cmd, "go test ") {
			problems = append(problems, fmt.Sprintf("line %d: `go test` is not the start of the command: %s", line, cmd))
			return
		}
		if _, err := posixArgs(cmd); err != nil {
			problems = append(problems, fmt.Sprintf("line %d: %v: %s", line, err, cmd))
			return
		}
		found = append(found, ciGoTest{command: cmd, experiment: experiment()})
	}
	setExperiment := func(entry string) {
		name, value, ok := strings.Cut(entry, ":")
		if ok && strings.TrimSpace(name) == "GOEXPERIMENT" && len(scopes) > 0 {
			scopes[len(scopes)-1].experiment = strings.Trim(strings.TrimSpace(value), `"'`)
		}
	}

	for n, raw := range strings.Split(workflow, "\n") {
		line := n + 1
		trimmed := strings.TrimSpace(raw)
		indent := len(raw) - len(strings.TrimLeft(raw, " "))
		if blockIndent >= 0 {
			if trimmed == "" || indent > blockIndent {
				if blockIsRun && !strings.HasPrefix(trimmed, "#") && strings.Contains(trimmed, "go test") {
					record(line, trimmed)
				}
				continue
			}
			blockIndent = -1
		}
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			continue
		}
		key := indent
		if rest, ok := strings.CutPrefix(trimmed, "- "); ok {
			// A list item starts a new mapping whose keys sit after the dash.
			trimmed, key = strings.TrimSpace(rest), indent+2
			for len(scopes) > 0 && scopes[len(scopes)-1].indent >= key {
				scopes = scopes[:len(scopes)-1]
			}
		} else {
			for len(scopes) > 0 && scopes[len(scopes)-1].indent > key {
				scopes = scopes[:len(scopes)-1]
			}
		}
		if envIndent >= 0 {
			if key > envIndent {
				setExperiment(trimmed)
				continue
			}
			envIndent = -1
		}
		name, value, _ := strings.Cut(trimmed, ":")
		value = strings.TrimSpace(value)
		blockValue := strings.HasPrefix(value, "|") || strings.HasPrefix(value, ">")
		switch {
		case name == "env":
			scopes = append(scopes, envScope{indent: key})
			if value == "" {
				envIndent = key
			} else {
				for _, entry := range strings.Split(strings.Trim(value, "{} "), ",") {
					setExperiment(entry)
				}
			}
			continue
		case name == "run" && blockValue:
			blockIndent, blockIsRun = key, true
			continue
		case name == "run" && strings.Contains(value, "go test"):
			record(line, value)
			continue
		case blockValue:
			blockIndent, blockIsRun = key, false
		}
		if strings.Contains(trimmed, "go test") {
			problems = append(problems, fmt.Sprintf("line %d: `go test` outside a run command: %s", line, trimmed))
		}
	}
	return found, problems
}

func argvKey(args []string) string { return strings.Join(args, "\x00") }

// TestCheckRunsTheGoTestsCIRunsAndNoMore pins `mise run check` to the Go test
// commands CI runs, compared as argument lists. The full suite under -race
// outlasts the 30-minute package limit on an 8-core machine, so it must stay
// the opt-in `test:race` task and out of the gate.
func TestCheckRunsTheGoTestsCIRunsAndNoMore(t *testing.T) {
	tasks := loadMiseTasks(t)
	raw, err := os.ReadFile(filepath.Join("..", "..", ".github", "workflows", "test.yml"))
	if err != nil {
		t.Fatalf("read test workflow: %v", err)
	}
	steps, problems := scanWorkflowGoTests(string(raw))
	for _, problem := range problems {
		t.Errorf(".github/workflows/test.yml %s", problem)
	}
	if len(steps) == 0 {
		t.Fatal("found no go test step in .github/workflows/test.yml")
	}
	ci := map[string]ciGoTest{}
	for _, step := range steps {
		args, _ := posixArgs(step.command) // scanWorkflowGoTests already rejected unsplittable commands
		ci[argvKey(args)] = step
	}

	local := map[string]ciGoTest{}
	for _, name := range closure(t, tasks, "check") {
		for _, cmd := range tasks[name].commands() {
			if !strings.HasPrefix(cmd, "go test ") {
				continue
			}
			args, err := portableArgs(cmd)
			if err != nil {
				t.Errorf("mise task %s: %v: %s", name, err, cmd)
				continue
			}
			local[argvKey(args)] = ciGoTest{command: cmd, experiment: tasks[name].Env["GOEXPERIMENT"]}
		}
	}

	for key, step := range ci {
		got, ok := local[key]
		if !ok {
			t.Errorf("CI runs %q but `mise run check` does not", step.command)
			continue
		}
		if got.experiment != step.experiment {
			t.Errorf("%q: check sets GOEXPERIMENT=%q, CI sets %q", step.command, got.experiment, step.experiment)
		}
	}
	for key, task := range local {
		if _, ok := ci[key]; !ok {
			t.Errorf("`mise run check` runs %q, which CI does not", task.command)
		}
	}
}

func TestScanWorkflowGoTests(t *testing.T) {
	workflow := `env:
  TOP: 1
jobs:
  lint:
    steps:
      - run: go vet ./...
      - name: fallback
        env: { GOEXPERIMENT: nojsonv2 }
        run: go test -count=1 -run 'Cache|Encode' ./internal/sem
      - run: go test -timeout 30m ./...
      - name: block env
        env:
          GIT_CONFIG_GLOBAL: /dev/null
          GOEXPERIMENT: "jsonv2"
        run: |
          # go test in a comment is not a command
          go build ./...
          go test -run "^TestBlock$" ./internal/cli
  job-env:
    env:
      GOEXPERIMENT: boringcrypto
    steps:
      - run: go test ./internal/gitutil
  after:
    steps:
      - run: >
          go test ./internal/agentsetup
`
	got, problems := scanWorkflowGoTests(workflow)
	if len(problems) != 0 {
		t.Fatalf("problems: %q", problems)
	}
	want := []ciGoTest{
		{command: "go test -count=1 -run 'Cache|Encode' ./internal/sem", experiment: "nojsonv2"},
		{command: "go test -timeout 30m ./..."},
		{command: `go test -run "^TestBlock$" ./internal/cli`, experiment: "jsonv2"},
		{command: "go test ./internal/gitutil", experiment: "boringcrypto"},
		{command: "go test ./internal/agentsetup"},
	}
	if !slices.Equal(got, want) {
		t.Fatalf("scanWorkflowGoTests:\n got %q\nwant %q", got, want)
	}

	for _, bad := range []string{
		"steps:\n  - run: GOEXPERIMENT=x go test ./...\n",
		"steps:\n  - run: go test ./... | tee log\n",
		"steps:\n  - run: |\n      cd sub && go test ./...\n",
		"steps:\n  - run: |\n      go test \\\n        ./...\n",
		"steps:\n  - name: go test everything\n    run: make test\n",
	} {
		if got, problems := scanWorkflowGoTests(bad); len(problems) == 0 {
			t.Errorf("scanWorkflowGoTests(%q) = %q with no problem, want one", bad, got)
		}
	}
}

func TestPortableArgs(t *testing.T) {
	for cmd, want := range map[string][]string{
		`go test -run "^TestX$" ./internal/cli`:  {"go", "test", "-run", "^TestX$", "./internal/cli"},
		`go test -run "Cache|Encode" ./internal`: {"go", "test", "-run", "Cache|Encode", "./internal"},
		"go test -timeout 30m ./...":             {"go", "test", "-timeout", "30m", "./..."},
	} {
		got, err := portableArgs(cmd)
		if err != nil || !slices.Equal(got, want) {
			t.Errorf("portableArgs(%q) = %q, %v; want %q", cmd, got, err, want)
		}
		if posix, err := posixArgs(cmd); err != nil || !slices.Equal(posix, want) {
			t.Errorf("posixArgs(%q) = %q, %v; want %q", cmd, posix, err, want)
		}
	}
	for _, cmd := range []string{
		`go test -run '^TestX$' ./internal/cli`, // cmd keeps single quotes
		`go test -run ^TestX$ ./internal/cli`,   // ^ escapes in cmd
		`go test -run Cache|Encode ./internal`,  // | pipes in both
		`go test -run "$PATTERN" ./internal`,    // sh expands $NAME in double quotes
		`go test -run "%PATTERN%" ./internal`,   // cmd expands %NAME%
	} {
		if got, err := portableArgs(cmd); err == nil {
			t.Errorf("portableArgs(%q) = %q, want an error", cmd, got)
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
