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
	if !ambiguous || !reflect.DeepEqual(got, []string{"rg x", "cat foo"}) {
		t.Errorf("scripts: %q", got)
	}
}

func TestWalkShellStages(t *testing.T) {
	t.Parallel()
	var stages []ShellStage
	ambiguous := WalkShellStages(t.Context(), "cd sub && rg x; cat $(entire graph query) | head", func(string) bool { return false }, func(stage ShellStage) bool {
		stages = append(stages, stage)
		return true
	})
	want := []ShellStage{
		{Source: "cd sub", Outer: "cd sub"},
		{Source: "rg x", Conditional: true},
		{Source: "cat $(entire graph query)", Outer: "cat _"},
		{Source: "entire graph query", Outer: "entire graph query"},
	}
	if !ambiguous || !reflect.DeepEqual(stages, want) {
		t.Fatalf("ambiguous=%v, stages=%+v", ambiguous, stages)
	}
}

func TestWalkShellStagesCancellation(t *testing.T) {
	t.Parallel()
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	visits := 0
	WalkShellStages(ctx, "rg a; rg b", func(string) bool { return false }, func(ShellStage) bool {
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
