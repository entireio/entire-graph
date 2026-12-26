package sem

import (
	"context"
	"reflect"
	"testing"
)

func TestWrappedShellScripts(t *testing.T) {
	t.Parallel()
	js := `function later(){tools.exec_command({cmd:'rg hidden'})}; const results=await Promise.all([tools.exec_command({cmd:"rg x"}),tools.exec_command({cmd:'cat foo'})]); if (x) await tools.exec_command({cmd:'cat bad'}); const s="tools.exec_command({cmd:'rg bad'})";`
	got, ambiguous := WrappedShellScripts(t.Context(), js)
	if !ambiguous || !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x"}, {Script: "cat foo"}}) {
		t.Errorf("scripts: %q", got)
	}
}

func TestWalkShellStages(t *testing.T) {
	t.Parallel()
	var stages []ShellStage
	ambiguous := WalkShellStages(t.Context(), "cd sub && rg x; cat $(entire graph query) | head", func(stage ShellStage) bool {
		stages = append(stages, stage)
		return true
	})
	want := []ShellStage{
		{Source: "cd sub", Outer: "cd sub", Command: "cd sub", Name: "cd", Args: []string{"sub"}, End: 6},
		{Source: "rg x", Name: "rg", Args: []string{"x"}, Conditional: true, Fallible: true, Start: 10, End: 14},
		{Source: "cat $(entire graph query)", Outer: "cat _", Command: "cat $(entire graph query)", Name: "cat", Args: []string{"$(entire graph query)"}, PipelineHead: true, Fallible: true, Start: 16, End: 48, ShellEnd: 48},
		{Source: "entire graph query", Outer: "entire graph query", Command: "entire graph query", Name: "entire", Args: []string{"graph", "query"}, Start: 22, End: 40, ShellEnd: 41},
	}
	if !ambiguous || !reflect.DeepEqual(stages, want) {
		t.Fatalf("ambiguous=%v, stages=%+v", ambiguous, stages)
	}
}

func TestWalkShellStagesBranchEffects(t *testing.T) {
	t.Parallel()
	type got struct {
		source              string
		exits, errexit, dir bool
		shellEnd            uint32
	}
	var stages []got
	script := "x && { set -e; cd a; }; y || (set -e; exit 1); if c; then builtin cd b; set +o errexit; fi; z || set -o pipefail; (w || exit); f() { return; exit; }; g() { return; }; v || exec rg x; u && exec >log"
	WalkShellStages(t.Context(), script, func(stage ShellStage) bool {
		if stage.Conditional || stage.Unvisited {
			stages = append(stages, got{stage.Source, stage.Exits, stage.SetsErrexit, stage.ChangesDir, stage.ShellEnd})
		}
		return true
	})
	want := []got{
		{source: "{ set -e; cd a; }", errexit: true, dir: true},
		{source: "(set -e; exit 1)"},
		{source: "if c; then builtin cd b; set +o errexit; fi", errexit: true, dir: true},
		{source: "set -o pipefail"},
		{source: "exit", exits: true, shellEnd: 125},
		{source: "f() { return; exit; }", exits: true},
		{source: "g() { return; }"},
		{source: "exec rg x", exits: true},
		{source: "exec"},
	}
	if !reflect.DeepEqual(stages, want) {
		t.Fatalf("stages %+v\nwant   %+v", stages, want)
	}
}

func TestErrexitOption(t *testing.T) {
	t.Parallel()
	for _, tt := range []struct {
		words  []string
		on, ok bool
	}{
		{[]string{"set", "-e"}, true, true},
		{[]string{"set", "-euo", "pipefail"}, true, true},
		{[]string{"set", "+o", "errexit"}, false, true},
		{[]string{"set", "-o", "pipefail"}, false, false},
		{[]string{"set", "--", "-e"}, false, false},
		{[]string{"set", "-o", "pipefail", "-e"}, true, true},
		{[]string{"set", "-eo", "errexit"}, true, true},
		{[]string{"echo", "-e"}, false, false},
	} {
		if on, ok := ErrexitOption(tt.words); on != tt.on || ok != tt.ok {
			t.Errorf("%q: on=%v ok=%v", tt.words, on, ok)
		}
	}
}

func TestWalkShellStagesBackground(t *testing.T) {
	t.Parallel()
	var stages []ShellStage
	WalkShellStages(t.Context(), "cd sub & false; rg x", func(stage ShellStage) bool {
		stages = append(stages, stage)
		return true
	})
	if len(stages) != 3 || stages[0].TopLevel || stages[0].Fallible || stages[0].ShellEnd != 6 || !stages[1].TopLevel || stages[1].ShellEnd != 0 {
		t.Fatalf("background job: %+v", stages)
	}
}

func TestWalkShellStagesRedirects(t *testing.T) {
	t.Parallel()
	type got struct {
		command                              string
		top, head, stdout, heredoc, fallible bool
	}
	var stages []got
	script := "cat <<'END'\nif n > 0 { x -> y }\nEND\nrg x 2>/dev/null >&2; rg y >> out | head\n{ cat a; } &> log\n! rg z\nrg w 1>f"
	WalkShellStages(t.Context(), script, func(stage ShellStage) bool {
		stages = append(stages, got{stage.Command, stage.TopLevel, stage.PipelineHead, stage.StdoutRedirected, stage.Heredoc, stage.Fallible})
		return true
	})
	want := []got{
		{command: "cat", top: true, heredoc: true, fallible: true},
		{command: "rg x", top: true, fallible: true},
		{command: "rg y", head: true, stdout: true, fallible: true},
		{command: "cat a", stdout: true, fallible: true},
		{command: "rg z"},
		{command: "rg w", top: true, stdout: true, fallible: true},
	}
	if !reflect.DeepEqual(stages, want) {
		t.Fatalf("stages %+v\nwant   %+v", stages, want)
	}
}

func TestWrappedShellScriptsWorkdir(t *testing.T) {
	t.Parallel()
	got, ambiguous := WrappedShellScripts(t.Context(), `text((await tools.exec_command({cmd:"rg x", workdir:"/repo/sub"})).output)`)
	if ambiguous || !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x", Workdir: "/repo/sub"}}) {
		t.Fatalf("scripts %q ambiguous=%v", got, ambiguous)
	}
	if got, ambiguous := WrappedShellScripts(t.Context(), "tools.exec_command({cmd:'rg x', workdir:dir})"); !ambiguous || len(got) != 0 {
		t.Fatalf("computed workdir: %q ambiguous=%v", got, ambiguous)
	}
}

func TestWalkShellStagesCancellation(t *testing.T) {
	t.Parallel()
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	visits := 0
	WalkShellStages(ctx, "rg a; rg b", func(ShellStage) bool {
		visits++
		cancel()
		return true
	})
	if visits != 1 {
		t.Fatalf("visited %d stages after cancellation at the first stage", visits)
	}
	if scripts, _ := WrappedShellScripts(ctx, "tools.exec_command({cmd:'rg x'})"); len(scripts) != 0 {
		t.Fatalf("parsed cancelled wrapper: %q", scripts)
	}
}
