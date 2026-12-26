package sem

import (
	"context"
	"reflect"
	"slices"
	"strings"
	"testing"
)

func TestWrappedShellScripts(t *testing.T) {
	t.Parallel()
	js := `function later(){tools.exec_command({cmd:'rg hidden'})}; const results=await Promise.all([tools.exec_command({cmd:"rg x"}),tools.exec_command({cmd:'cat foo'})]); if (x) await tools.exec_command({cmd:'cat bad'}); const s="tools.exec_command({cmd:'rg bad'})";`
	got, ambiguous := WrappedShellScripts(t.Context(), js)
	// The function declaration, the computed initialiser and the branch are
	// not top-level statements of the allowed shapes; a literal initialiser is.
	// The calls in the function body and the branch may run: they are
	// reported unattributed, after the others.
	if !ambiguous || !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x", Unattributed: true}, {Script: "cat foo", Unattributed: true}, {Script: "rg hidden", Unattributed: true}, {Script: "cat bad", Unattributed: true}}) {
		t.Errorf("scripts: %+v", got)
	}
}

// A top-level declaration keeps the wrapper's calls confirmed only when every
// initialiser is a literal.
func TestWrappedShellScriptsDeclarations(t *testing.T) {
	t.Parallel()
	call := "; text((await tools.exec_command({cmd:'rg x'})).output)"
	for prefix, unattributed := range map[string]bool{
		"const n = 1, s = 'a', t = `b`; var o = {a: [1, \"x\", null, true], 'b': false}": false,
		"let u":                               true,
		"const n = 1; let n = 2":              true,
		"const tools = null":                  true,
		"let undefined = 1":                   true,
		"tools = null":                        true,
		"text = 1":                            true,
		"null.x":                              true,
		"setup()":                             true,
		"await notify('start')":               false,
		"(tools.exec_command({cmd:'cat y'}))": false,
		"let text = 1":                        true,
		"const {a} = null":                    true,
		"const [a] = 1":                       true,
		"const t = `${x}`":                    true,
		"const f = () => 1":                   true,
		"const o = {[k]: 1}":                  true,
		"const o = {a}":                       true,
		"const r = await tools.exec_command({cmd:'cat y'})": true,
		"function f() {}": true,
		"class A {}":      true,
	} {
		got, _ := WrappedShellScripts(t.Context(), prefix+call)
		if len(got) == 0 || got[len(got)-1].Script != "rg x" || got[len(got)-1].Unattributed != unattributed {
			t.Errorf("%q: %+v", prefix, got)
		}
	}
}

// An expression other than a wrapper call may stop the calls after it, not
// the ones before.
func TestWrappedShellScriptsLaterExpression(t *testing.T) {
	t.Parallel()
	for _, stop := range []string{"tools = null", "text(tools = null)", "notify(null.x)", "await Promise.all([setup()])", "text(await setup())", "text(x)", "await Promise.all(null)", "await Promise.all()", "await tools.exec_command({})", "tools.exec_command(null)"} {
		got, ambiguous := WrappedShellScripts(t.Context(), "text((await tools.exec_command({cmd:'rg x'})).output); "+stop+"; await tools.exec_command({cmd:'rg y'})")
		if !ambiguous || !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x"}, {Script: "rg y", Unattributed: true}}) {
			t.Errorf("%q: scripts %+v ambiguous=%v", stop, got, ambiguous)
		}
	}
	// A computed initialiser stops the calls after it; a wrapper name, bound
	// before its declaration runs, reaches the calls before it too.
	got, _ := WrappedShellScripts(t.Context(), "text((await tools.exec_command({cmd:'rg x'})).output); const r = await tools.exec_command({cmd:'rg y'}); text(r.output)")
	if !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x"}, {Script: "rg y", Unattributed: true}}) {
		t.Errorf("computed initialiser: %+v", got)
	}
	got, _ = WrappedShellScripts(t.Context(), "await tools.exec_command({cmd:'rg x', timeout: tools.exec_command({cmd:'rg y'})}); text(tools.exec_command({cmd:'rg z', workdir: d}, tools.exec_command({cmd:'rg w'})))")
	if !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x", Unattributed: true}, {Script: "rg y", Unattributed: true}, {Script: "rg z", Unattributed: true}, {Script: "rg w", Unattributed: true}}) {
		t.Errorf("nested commands: %+v", got)
	}
	got, _ = WrappedShellScripts(t.Context(), "await tools.exec_command({cmd:'rg x'}); let tools = 1")
	if !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x", Unattributed: true}}) {
		t.Errorf("later wrapper name: %+v", got)
	}
	got, _ = WrappedShellScripts(t.Context(), "await Promise.all([tools.exec_command({cmd:'rg x'}), tools.exec_command({cmd:'rg y'})]); text('done')")
	if !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x"}, {Script: "rg y"}}) {
		t.Errorf("wrapper calls only: %+v", got)
	}
	// An element evaluated after a call cannot stop it; an option of the
	// call's own is evaluated before it runs.
	got, _ = WrappedShellScripts(t.Context(), "await Promise.all([tools.exec_command({cmd:'rg x'}), tools.exec_command({cmd:'rg y', timeout: setup()}), tools.exec_command({cmd:'rg z'})])")
	if !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x"}, {Script: "rg y", Unattributed: true}, {Script: "rg z", Unattributed: true}}) {
		t.Errorf("element after a call: %+v", got)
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
		{Source: "cd sub", Command: "cd sub", Name: "cd", Args: []string{"sub"}, Attributed: true},
		{Source: "rg x", Command: "rg x", Name: "rg", Args: []string{"x"}, Attributed: true},
		{Source: "cat $(entire graph query)", Command: "cat $(entire graph query)", Name: "cat", Args: []string{"$(entire graph query)"}, Statement: 1},
		{Source: "entire graph query", Command: "entire graph query", Name: "entire", Args: []string{"graph", "query"}, Statement: 1},
	}
	if !ambiguous || !reflect.DeepEqual(stages, want) {
		t.Fatalf("ambiguous=%v, stages=%+v", ambiguous, stages)
	}
}

// attributedShapes reports, for each stage named rg, whether the walk
// attributed it, accepting every stage named rg as a reader.
func attributedShapes(t *testing.T, script string) (got []bool, ambiguous bool) {
	ambiguous = WalkShellStages(t.Context(), script, func(stage ShellStage) bool {
		if stage.Name == "rg" {
			got = append(got, stage.Attributed)
		}
		return stage.Name == "rg"
	})
	return got, ambiguous
}

func TestWalkShellStagesAllowedShapes(t *testing.T) {
	t.Parallel()
	for _, script := range []string{
		"rg x",
		"FOO=1 rg x \"$Y\" ${Z} 'q' 2>/dev/null",
		"rg x | head -5 | grep y",
		"rg x <<'END'\n$(not run)\nEND",
		"cd sub; rg x",
		"cd sub && rg x",
		"pushd sub && rg x; popd",
		"echo start >&2; printf 'x' > f && rg x",
		"export A=1 B=$C; rg x",
		"true; : note && rg x",
		"# comment\nrg y\nrg x",
		"rg x || true",
		"rg x && cd sub",
	} {
		if got, _ := attributedShapes(t, script); len(got) == 0 || slices.Contains(got, false) {
			t.Errorf("%q: attributed %v", script, got)
		}
	}
}

func TestWalkShellStagesExcludedConstructs(t *testing.T) {
	t.Parallel()
	for _, script := range []string{
		"die() { exit 1; }; rg x",
		"rg x; f() { :; }",
		"set -e; rg x",
		"rg x; set +e",
		"trap 'echo bye' EXIT; rg x",
		"exec >log; rg x",
		"eval true; rg x",
		"source env.sh; rg x",
		". env.sh; rg x",
		"exit 0 & rg x",
		"builtin return; rg x",
		"alias rg=grep; rg x",
		"shopt -s expand_aliases; rg x",
		"if true; then rg x; fi",
		"for f in a; do rg x; done",
		"while true; do rg x; done",
		"case a in a) rg x;; esac",
		"{ rg x; }",
		"(rg x)",
		"y=$(rg x)",
		"cat $(rg x)",
		"diff <(rg x) f",
		"rg x &",
		"coproc rg x",
		"go build; rg x",
		"FOO=1; rg x",
		"echo start; rg x",
		"cd $(pwd); rg x",
		"rg $(cat pattern)",
		"rg ${X:-y}",
		": \"${X:?}\"; rg x",
		"rg x <<'EOF' && ls\nEOF",
		"rg $((1+1))",
		"! rg x",
		"true || rg x",
		"cd a || cd b; rg x",
		"rg y && rg x", // the last stage is the lookup under test
		"rg x && go build",
		"rg x || echo failed",
		"rg x (",
		"export A=$(pwd); rg x",
		"local A=1; rg x",
	} {
		got, ambiguous := attributedShapes(t, script)
		if len(got) > 0 && got[len(got)-1] || !ambiguous && !strings.Contains(script, "||") && !strings.Contains(script, "&&") {
			t.Errorf("%q: attributed %v, ambiguous %v", script, got, ambiguous)
		}
		// A coprocess hides the command it runs behind its own name.
		if len(got) == 0 && !strings.HasPrefix(script, "coproc") {
			t.Errorf("%q: unattributed stage not visited", script)
		}
	}
}

func TestWalkShellStagesRedirects(t *testing.T) {
	t.Parallel()
	type got struct {
		command              string
		top, stdout, heredoc bool
	}
	var stages []got
	script := "cat <<'END'\nif n > 0 { x -> y }\nEND\nrg x 2>/dev/null >&2; rg y >> out | head\ncat a &> log\nrg w 1>f"
	WalkShellStages(t.Context(), script, func(stage ShellStage) bool {
		stages = append(stages, got{stage.Command, stage.TopLevel, stage.StdoutRedirected, stage.Heredoc})
		return true
	})
	want := []got{
		{command: "cat", top: true, heredoc: true},
		{command: "rg x", top: true, stdout: true}, // >&2 after 2>/dev/null
		{command: "rg y", stdout: true},
		{command: "cat a", top: true, stdout: true},
		{command: "rg w", top: true, stdout: true},
	}
	if !reflect.DeepEqual(stages, want) {
		t.Fatalf("stages %+v\nwant   %+v", stages, want)
	}
}

func TestWrappedShellScriptsWorkdir(t *testing.T) {
	t.Parallel()
	got, ambiguous := WrappedShellScripts(t.Context(), `text((await tools.exec_command({cmd:"rg x", workdir:"/repo/sub"})).output)`)
	if ambiguous || !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x", Workdir: "/repo/sub"}}) {
		t.Fatalf("scripts %+v ambiguous=%v", got, ambiguous)
	}
	// The call may run, so it is reported, but unattributed: its root is unknown.
	if got, ambiguous := WrappedShellScripts(t.Context(), "tools.exec_command({cmd:'rg x', workdir:dir})"); !ambiguous || !reflect.DeepEqual(got, []WrappedScript{{Script: "rg x", Unattributed: true}}) {
		t.Fatalf("computed workdir: %+v ambiguous=%v", got, ambiguous)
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
		t.Fatalf("parsed cancelled wrapper: %+v", scripts)
	}
}
