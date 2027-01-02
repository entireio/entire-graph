package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func codexHeader(session, cwd string) string {
	return fmt.Sprintf(`{"type":"session_meta","payload":{"id":%q,"cwd":%q}}`, session, cwd)
}

func codexCall(id, name, args string) string {
	return fmt.Sprintf(`{"type":"response_item","payload":{"type":"function_call","name":%q,"arguments":%q,"call_id":%q}}`, name, args, id)
}

func codexExec(id, cmd string) string {
	return codexCall(id, "exec_command", fmt.Sprintf(`{"cmd":%q}`, cmd))
}

func codexOutput(id, output string) string {
	return fmt.Sprintf(`{"type":"response_item","payload":{"type":"function_call_output","call_id":%q,"output":%q}}`, id, output)
}

func TestStatsCodexReverseCompletion(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	const path = "session.jsonl"
	const usage = `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10,"reasoning_output_tokens":4}}}}`
	const done = "Process exited with code 0\nOutput:\n"
	poll := func(id string, session string) string {
		return codexCall(id, "write_stdin", `{"session_id":`+session+`,"chars":""}`)
	}
	chunk := codexOutput("p2", "Process running with session ID 22\nOutput:\n.go")
	writeTranscript(t, dir, path, codexHeader("test", "/project"),
		codexExec("a", "entire graph query --query A"),
		codexOutput("a", "Process running with session ID 11\nOutput:\n1. a"),
		codexExec("b", "entire graph impact --symbol B"),
		codexOutput("b", "Process running with session ID 22\nOutput:\n1. b"),
		poll("p2", "22"), chunk, chunk,
		poll("p3", "22"), codexOutput("p3", done+":8"),
		usage, usage,
		codexExec("c", "cat b.go | head"), codexOutput("c", done+"abc"),
		poll("p1", "11"), codexOutput("p1", done+".go:1"),
		codexExec("d", "rg x ."), codexOutput("d", done+"match"),
		codexExec("e", "entire graph neighbors --symbol missing"),
		codexOutput("e", "Process exited with code 1\nOutput:\nerr"),
		codexExec("f", "entire graph search --query F"), codexOutput("f", "Process running with session ID 33\nOutput:\ntail"),
		codexExec("g", "entire graph query --query missing"),
		`{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":250,"cached_input_tokens":160,"output_tokens":15,"reasoning_output_tokens":4}}}}`,
	)
	args := []string{"--transcript", filepath.Join(dir, path), "--since", "all", "--no-cache"}
	r := runStatsJSON(t, append(args, "--format", "json")...)
	if r.Sessions != 1 || r.GraphCalls != 5 || r.GraphLocateCalls != 5 || r.CreditedGraphCalls != 3 || r.ExplorationCalls != 2 || r.GraphReturnedBytes != 21 || r.ExplorationReturnedBytes != 8 ||
		r.GraphLocateRequery != 1 || r.GraphLocateReadUnknownSpan != 1 || r.GraphLocateError != 1 || r.GraphLocateDisplaced != 0 || r.IncompleteCalls != 2 || r.PartialReturnedBytes != 4 ||
		r.SessionTokens != (statsTokens{Input: 90, CacheRead: 160, Output: 15, Total: 265}) || r.SessionsWithSavingsComparison != 1 || r.ObservedNetBytes != -21 {
		t.Fatalf("unexpected reverse delivery stats: %+v", r)
	}
	for _, want := range []statsCount{{Name: "query", Calls: 2, ReturnedBytes: 9, ReturnedTokens: 2}, {Name: "impact", Calls: 1, ReturnedBytes: 9, ReturnedTokens: 2}, {Name: "neighbors", Calls: 1, ReturnedBytes: 3}, {Name: "search", Calls: 1}} {
		if got, ok := findCount(r.GraphByVerb, want.Name); !ok || got != want {
			t.Errorf("got %+v want %+v", got, want)
		}
	}
	var out bytes.Buffer
	if err := runStats(t.Context(), Options{Stdout: &out}, append(args, "--verbose")); err != nil {
		t.Fatal(err)
	}
	for _, part := range []string{"graph calls: 5", "2 incomplete calls (4 partial bytes)", "input 90", "cache read 160", "output 15", "not measured savings"} {
		if !strings.Contains(out.String(), part) {
			t.Errorf("missing %q in %s", part, out.String())
		}
	}
}

func TestStatsCodexSameReportForEitherEngineWithoutCompanion(t *testing.T) {
	dir := t.TempDir()
	writeTranscript(t, dir, "engine.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "entire graph query --query A; rg x ."), codexOutput("a", "a.go:1\nmatch"),
		codexExec("b", "entire graph impact --symbol B"), codexOutput("b", "Process exited with code 0\nOutput:\nb.go:2"),
		codexExec("c", "cat b.go"), codexOutput("c", "body"),
		`{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":40,"cached_input_tokens":10,"output_tokens":5}}}}`)
	// Stats is a host report: it must not need the companion even with retired settings.
	t.Setenv("ENTIRE_GRAPH_RUST_BINARY", filepath.Join(t.TempDir(), "missing"))
	args := []string{"--sessions-dir", dir, "--since", "all", "--format", "json", "--no-cache"}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	withGo := runStatsJSON(t, args...)
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	withRust := runStatsJSON(t, args...)
	if withGo.GraphCalls != 2 || withGo.ExplorationCalls != 2 || withGo.SessionTokens.Total != 45 || !reflect.DeepEqual(withGo, withRust) {
		t.Fatalf("engine changed stats:\ngo   %+v\nrust %+v", withGo, withRust)
	}
}

func TestStatsCodexBatchAndWait(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "wrapped.jsonl", codexHeader("s", "/repo"),
		`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"w","input":"text(await tools.exec_command({cmd:'entire graph query --query Q'}))"}}`,
		`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"w","output":{"type":"text","text":"Script running with cell ID 8\nOutput:\n1. src/"}}}`,
		codexExec("before", "rg x ."), codexOutput("before", "ok"),
		codexCall("wait", "wait", `{"cell_id":"8"}`), codexOutput("wait", "Script completed\nOutput:\na.go:3"),
		codexExec("mixed", "cat src/a.go; entire graph impact --symbol A; rg x . | head"),
		codexOutput("mixed", "unsplit"),
	)
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.Sessions != 1 || r.GraphCalls != 2 || r.ExplorationCalls != 3 || r.GraphReturnedBytes != 13 || r.ExplorationReturnedBytes != 2 || r.GraphLocateReadUnknownSpan != 1 || r.AmbiguousCalls != 3 || r.UnattributedReturnedBytes != 7 || r.CreditedGraphCalls != 1 {
		t.Fatalf("unexpected mixed delivery: %+v", r)
	}
}

func TestStatsCodexChunkedExecAndWait(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "chunks.jsonl", codexHeader("chunks", "/repo"),
		`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"w","input":"text(await tools.exec_command({cmd:'entire graph query --query Q'}))"}}`,
		`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"w","output":[{"type":"input_text","text":"Script running with cell ID 8\nOutput:\n1. "},{"type":"input_text","text":"src/"}]}}`,
		codexCall("poll", "wait", `{"cell_id":"8"}`),
		`{"type":"response_item","payload":{"type":"function_call_output","call_id":"poll","output":[{"type":"input_text","text":"Script completed\nOutput:\na."},{"type":"input_text","text":"go:3"}]}}`,
		codexExec("read", "cat src/a.go"), codexOutput("read", "body"))

	// Only the joined result "1. src/a.go:3" names the file read after completion.
	r := runStatsJSON(t, "--transcript", filepath.Join(dir, "chunks.jsonl"), "--since", "all", "--format", "json")
	if r.GraphCalls != 1 || r.GraphReturnedBytes != 13 || r.GraphLocateReadUnknownSpan != 1 ||
		r.IncompleteCalls != 0 || r.OrphanResults != 0 {
		t.Fatalf("chunked exec and wait: %+v", r)
	}
}

func TestStatsCodexCommands(t *testing.T) {
	t.Parallel()
	cases := []struct {
		cmd  string
		want []string
	}{
		{"entire graph query --query 'a; rg x' | head; cat x 2>/dev/null\nrg foo | tail", []string{"entire graph query --query 'a; rg x'", "cat x 2>/dev/null", "rg foo"}},
		{"false && entire graph impact; true || rg foo; for i in a b; do cat x; done; if test x; then rg x; fi", nil},
		{"cat <<'END' >out\nentire graph def x; rg foo\nEND\nsed -i 's/foo/bar/' x; echo 'rg x'; cat y > z; rg x > log", nil},
		{"bash -lc 'entire graph def x; grep x y'; x=$(entire graph neighbors)", []string{"entire graph def x", "grep x y"}},
		{"set -e; rg x; entire graph query", nil},
		{"set -o errexit; true; entire graph query; cat file", nil},
		{"set -e; set +e; rg x; entire graph query", nil},
		{"echo x | grep foo; go test ./... | tail -40", nil},
		{"cat <<'END'\nif n > 0 { x -> y }\nEND\nentire graph query", nil},
		{"entire graph query > q.json; cat q.json", []string{"entire graph query", "cat q.json"}},
		{"set -euo pipefail; rg -q x | head -1; entire graph query", nil},
		{"set -e; rg -q x 2>/dev/null; entire graph query", nil},
		{"cd sub 2>/dev/null; entire graph query --repo .", []string{"cd sub; entire graph query --repo ."}},
		{"(cd sub; entire graph query --repo .)", nil},
		{"! rg -n TODO x.go; entire graph query", nil},
		{"set -e; cd sub; entire graph query --repo . | head", nil},
		{"set -e; rg x; (entire graph query)", nil},
		{"set -e; rg x; entire graph query | head", nil},
		{"set -e; (rg x; entire graph query); cat y", nil},
		{"set -e; { rg x | head; }; entire graph query", nil},
		{"set -e; ! rg x; rg y || true; entire graph query", nil},
		{"set -e; cd repo && rg TODO; entire graph query", nil},
		{"set -e; rg x && rg y; entire graph query", nil},
		{"set -e; files=$(rg -l TODO); entire graph query", nil},
		{"set -e; export files=$(rg -l TODO); entire graph query", nil},
		{"set -e; if [ -d sub ]; then cd sub; fi; entire graph query", nil},
		{"set -e; for f in a b; do rg x $f; done; entire graph query", nil},
		{"if [ -d sub ]; then cd sub; fi; entire graph query", nil},
		{"rg x && cd sub; entire graph query --repo .", []string{"rg x"}},
		{"{ set -e; false; }; entire graph query", nil},
		{"{ set -e; }; rg x; entire graph query", nil},
		{"rg x && set -e; false; entire graph query", nil},
		{"set -e; true || set +e; rg x; entire graph query; false; cat y", nil},
		{"(set -e; false; rg x); entire graph query", nil},
		{"set -e; (set +e; false; rg x); entire graph query", nil},
		{"set -e; ( (false); rg x ); entire graph query", nil},
		{"(set -e; (false) || true; rg x); entire graph query", nil},
		{"{ rg x || exit 1; } || true; entire graph query", nil},
		{"set -e; rg x && true | false; entire graph query", nil},
		{"set -e; (false && true); entire graph query", nil},
		{"set -e; rg x && true; entire graph query", nil},
		{"set -e; rg x && (true\nfalse); entire graph query", nil},
		{"set -o pipefail -e; false; entire graph query", nil},
		{"cd sub & entire graph query --repo .", nil},
		{"exit 1 & entire graph query", nil},
		{"exec rg x; entire graph query", nil},
		{"exec >log; entire graph query", nil},
		{"builtin set -e; false; entire graph query", nil},
		{"command exit 1; entire graph query", nil},
		{"f() { exit 3; }; f; entire graph query", nil},
		{"f() { cd sub; }; f; entire graph query --repo .", nil},
		{"f() { return 1; }; f; entire graph query", nil},
		{"set -e; { false; }; entire graph query", nil},
		{"{ exit 1; }; entire graph query", nil},
		{"set -e; cd sub || exit 1; entire graph query", nil},
		{"set -e; rg -q x f || false; entire graph query", nil},
		{"cd sub || exit 1; entire graph query", nil},
		{"if [ ! -d sub ]; then exit 1; fi; entire graph query", nil},
		{"(rg x; exit 0); entire graph query", nil},
		{"(rg x; exit 0; entire graph query); cat y", nil},
		{"(rg x || exit 1; entire graph query); cat y", nil},
		{"set -e; (rg x || exit 1; rg y); entire graph query", nil},
		{"rg x || (exit 1); entire graph query", nil},
		{"die() { exit 1; }; entire graph query --query Q", nil},
		{"entire graph query | xargs cat", nil},
		{"entire graph query | sed -i s/a/b/ f", nil},
		{": \"${REPO:?}\"; entire graph query --repo .", nil},
		{"entire graph query --query x <<'EOF' && ls\nEOF", nil},
		{"cat <<'EOF' && entire graph query\nEOF", nil},
		{"entire graph query | cat - README.md", nil},
		{"entire graph query | grep foo other.go", nil},
		{"entire graph query | head other.go", nil},
		{"entire graph query | head 5", nil},
		{"entire graph query | grep -r foo", nil},
		{"entire graph query | tail -n +3 | grep -iv foo | head -n5", []string{"entire graph query"}},
		{"entire graph query | head -5 < notes.txt", nil},
		{"entire graph query | grep foo <<< text", nil},
		{"X=1 cd /other; entire graph query", nil},
		{"cd -; entire graph query", nil},
		{"popd; entire graph query --repo .", []string{"pushd; entire graph query --repo ."}},
		{"cd \"-\"; entire graph query", nil},
		{"cd ~/src; entire graph query", nil},
		{"export CDPATH=/srv; cd app; entire graph query", nil},
		{"rg -l foo | grep \"-re.\"", nil},
		{"rg -l foo | grep $P", nil},
		{"entire graph query | grep 'two words'", []string{"entire graph query"}},
		{"entire graph query --query x <<'EOF' >out\nEOF", nil},
		{"2>/dev/null entire graph query", nil},
		{"bash -euc 'entire graph query --query $Q'", nil},
		{"bash -ec 'grep -q x f; entire graph query'", nil},
		{"entire graph query --query x | grep {foo,bar}", nil},
		{"cd sub*; entire graph query", nil},
		{"time grep -rn foo .", nil},
		{"env -C ../other entire graph query", nil},
		{"sudo -D dir entire graph query", nil},
		{"A=1 >/dev/null entire graph query --query x", nil},
		{"printf -v CDPATH /tmp >/dev/null; cd sub; entire graph query", nil},
		{"exec entire graph query --query x", nil},
		{"eval 'entire graph query'", nil},
		{"ls; bash -c 'entire graph query --query x'", nil},
		{"'X=1' grep -rn foo .", nil},
		{"'sudo' grep -rn foo .", nil},
		{"command -pv rg foo", nil},
		{"entire graph query --repo=~/proj", []string{"pushd; entire 'graph' 'query'"}},
		{"entire graph query \"--repo\" ~/x foo", []string{"pushd; entire 'graph' 'query' 'foo'"}},
		{"export Q=--repo=/other; entire graph query $Q --query x", []string{"pushd; entire 'graph' 'query' '$Q' '--query' 'x'"}},
		{"export Y=' /etc/passwd'; entire graph query --query x | grep a$Y", nil},
		{"echo $'\\'; entire graph query y #'", nil},
		{"echo a\\; rg y", nil},
		{"timeout 1 entire graph query x", nil},
		{"true <<eof\nentire graph query foo\neof", nil},
		{"entire version <<eof\nentire graph query foo\neof", nil},
		{"entire graph query --query x <<eof\nnot a command\neof", []string{"entire graph query --query x"}},
		{"cat <<eof > notes.txt\nentire graph query\neof", nil},
		{"builtin cd sub; entire graph query --repo .", nil},
		{"true <<EOF\n EOF\ngrep foo . <<EOF\nEOF", nil},
		{"true <<EOF\nEOFX\nentire graph query <<EOF\nEOF", nil},
		{"true <<-EOF\n\tEOF\nentire graph query", []string{"entire graph query"}},
		{"entire graph def Foo 2>&1 --repo /abs/other", nil},
		{"rg x >out y", nil},
		{"grep -rn foo . 2>/dev/{null,zero}", nil},
		{"entire graph query <<EOF --repo /other/repo --query foo\nEOF", nil},
		{"zsh -c 'entire graph query --query why?'", nil},
		{"entire graph query --query \"why\"?", nil},
		{"export X=\"'\"; bash -c 'entire graph query '\"$X\"' x'", nil},
		{"entire graph query --query x 2> =err", nil},
		{"entire 'graph query' --repo . --query x", nil},
		{"entire graph query 3>out 1>&3", nil},
		{"entire graph query >&-", nil},
		{"entire graph query 2>&1", []string{"entire graph query"}},
		{"entire graph query x <<< --repo /abs", nil},
		{"entire graph query x <<<=foo", nil},
		{"entire graph query x >&0", nil},
		{"entire graph query --query x 2>out 1<&2", nil},
		{"entire graph query --query x 1<in", nil},
		{"export X='a b'; entire graph query --repo . --query x 2>$X", nil},
		{"entire graph query --repo . --query x 2>\"$NOPE\"", nil},
		{"entire graph query --repo . --query x | grep -H foo", nil},
		{"entire graph query --repo . --query x | grep -c foo", nil},
		{"entire graph query x ;;", nil},
		{"true\r\nentire graph query --query x", nil},
		{"cd sub\r\nentire graph query --query x", nil},
		{"cd \\\n/tmp/x; entire graph query --query x", nil},
		{"entire graph query x | egrep bar", nil},
		{"entire graph query --query foo | GREP_OPTIONS=-n grep foo", nil},
		{"export GREP_OPTIONS=-n; entire graph query --query foo | grep foo", nil},
		{"cd 0</dev/null\nentire graph query --repo . x", nil},
		{"entire graph query --query x 0</dev/null", nil},
		{"entire graph query x; { }", nil},
		{"entire graph query x; if true; then fi", nil},
		{"entire graph query x; while true; do done", nil},
		{"printf \"-v\" CDPATH /tmp >/dev/null; cd sub; entire graph query", nil},
		{"entire graph query --repo=/w/{app,lib} --query x", nil},
		{"entire graph query x; }", nil},
		{"entire graph query x; fi", nil},
		{"entire graph query x | grep -o .", nil},
		{"entire graph query x | builtin head -5", nil},
		{"case a in a) entire graph query x;; esac", nil},
		{"entire graph query --repo . --query x <<EOF\n`kill -9 $$`\nEOF", nil},
		{"entire graph query --repo . --query x <<'EOF'\n`literal`\nEOF", []string{"entire graph query --repo . --query x"}},
		{"entire graph query --query x < in", []string{"entire graph query --query x"}},
		{"entire graph query x 2> --repo=/abs", []string{"entire graph query x"}},
		{"entire graph' 'query --repo . --query x", nil},
		{"entire graph query --query 'why?' --repo=.", []string{"entire graph query --query 'why?' --repo=."}},
		{"grep \"x; entire graph query y <<EOF\nz\" \\\nEOF", nil},
		{"echo x >/tmp/{a,b}; entire graph query", nil},
		{"rg foo *.go 2>/dev/null", []string{"rg foo *.go 2>/dev/null"}},
		{"export V='; exit 0'; bash -c \"true $V; entire graph query --repo . x\"", nil},
		{"bash -c 'true $V; entire graph query --repo . x'", []string{"entire graph query --repo . x"}},
		{"command pushd sub && entire graph query --repo .", nil},
		{"export R=/abs/repo; entire graph query --repo $R", []string{"pushd; entire 'graph' 'query'"}},
		{"entire graph query --repo ~/proj", []string{"pushd; entire 'graph' 'query'"}},
		// Allowed shapes.
		{"FOO=1 entire graph query --query \"$Q\" 2>/dev/null | head -5", []string{"pushd; entire 'graph' 'query' '--query' '$Q'"}},
		{"cd sub && entire graph query --repo .", []string{"cd sub; entire graph query --repo ."}},
		{"cd sub && rg x; entire graph query --repo .", []string{"rg x", "pushd; entire graph query --repo ."}},
		{"export FLAGS='--repo /other'; entire graph query --repo /repo $FLAGS --query Q", []string{"pushd; entire 'graph' 'query' '$FLAGS' '--query' 'Q'"}},
		{"echo start >&2; export A=1; true; : x && entire graph query", []string{"entire graph query"}},
		{"entire graph query || true; rg x", []string{"entire graph query", "rg x"}},
	}
	for _, tt := range cases {
		var batch codexBatch
		batch.shellBatch(t.Context(), tt.cmd, 0)
		if got := batch.commands; !reflect.DeepEqual(got, tt.want) {
			t.Errorf("%q got %#v want %#v", tt.cmd, got, tt.want)
		}
		// A lookup outside the allowed shapes is unattributed, never dropped.
		if tt.want == nil && strings.Contains(tt.cmd, "entire graph") && !strings.HasPrefix(tt.cmd, "cat <<'END'") && !strings.Contains(tt.cmd, "<<eof\nentire graph query foo") && !strings.Contains(tt.cmd, "EOFX") && !batch.conditional {
			t.Errorf("%q: lookup neither counted nor unconfirmed", tt.cmd)
		}
	}

}

// Output a lookup did not deliver alone is never priced as its result.
func TestStatsCodexShellOutputNotPriced(t *testing.T) {
	t.Parallel()
	for _, cmd := range []string{
		"bash -c 'entire graph query --query x' > /tmp/out",
		"echo noise >/dev/stdout; entire graph query --query x",
		"pushd src; entire graph query --query x",
		"entire graph query --query x >& out.txt",
		"cd /tmp; entire graph query --query x; cd -",
		"entire graph query 2>out 1>&2",
		"entire graph query 2>out >&2 | head -5",
		"entire graph query --query x; CDPATH=/ cd tmp",
		"entire graph query --repo . --query x; cat README.md 1>&2 2>err.txt",
		"entire graph query --query a; true | entire graph query --query b",
		"entire graph query x; cd ~ && cd -",
		"entire graph query --query x; cd /tmp; \"cd\" -",
		"entire graph query --repo . --query x; env true --version",
		"entire graph query --repo . --query x; ./true",
		"entire graph query --query x; bash -xc true",
		"entire graph query --repo . --query x; cat README.md >/dev/stdout",
		"entire graph query --repo . --query x; sed -n p README.md >/dev/stderr",
	} {
		var batch codexBatch
		batch.shellBatch(t.Context(), cmd, 0)
		if len(batch.commands) != 1 || !batch.ambiguous {
			t.Errorf("%q: commands %q ambiguous %v", cmd, batch.commands, batch.ambiguous)
		}
	}
}

// A call after a statement that may stop the wrapper is not confirmed.
func TestStatsCodexWrapperThrowLeavesCallUnconfirmed(t *testing.T) {
	t.Parallel()
	input, err := json.Marshal("throw new Error('stop'); text(await tools.exec_command({cmd:'entire graph query'}))")
	if err != nil {
		t.Fatal(err)
	}
	batch, _ := codexCommands(t.Context(), "exec", input, "/repo")
	if len(batch.commands) != 0 || !batch.conditional || !batch.ambiguous {
		t.Fatalf("throw before call: %+v", batch)
	}
}

// An argument list is one simple command of literal words, decided as the
// same command written as a string is.
func TestStatsCodexArgumentList(t *testing.T) {
	t.Parallel()
	for _, tt := range []struct {
		words []string
		want  []string
	}{
		{[]string{"entire", "graph", "query", "--query", "find the code"}, []string{"entire graph query --query 'find the code'"}},
		{[]string{"/usr/local/bin/entire-graph", "query", "--query", "x"}, []string{"/usr/local/bin/entire-graph query --query x"}},
		{[]string{"rg", "foo;bar", "."}, []string{"rg 'foo;bar' ."}},
		{[]string{"entire", "graph", "query; rg x"}, nil},
		{[]string{"FOO=1", "rg", "x"}, nil},
		{[]string{"../bin/rg", "x"}, nil},
		{[]string{"bash/", "-c", "entire graph query --query x"}, nil},
		{[]string{"rg", "$HOME", "*.go"}, []string{"rg '$HOME' '*.go'"}},
	} {
		input, err := json.Marshal(map[string][]string{"command": tt.words})
		if err != nil {
			t.Fatal(err)
		}
		if batch, _ := codexCommands(t.Context(), "shell", input, "/repo"); !reflect.DeepEqual(batch.commands, tt.want) {
			t.Errorf("%q got %#v want %#v", tt.words, batch.commands, tt.want)
		}
	}
}

// A command named by a literal absolute path is that tool; a relative path,
// a path through .., an expansion in it or a name that only resembles the
// tool is not.
func TestStatsCodexCommandPath(t *testing.T) {
	t.Parallel()
	for cmd, want := range map[string][]string{
		"/usr/bin/rg foo .":                           {"/usr/bin/rg foo ."},
		"/usr/local/bin/entire-graph query --query x": {"/usr/local/bin/entire-graph query --query x"},
		"bin/entire graph query --query x":            nil,
		"rg x | ./head -5":                            nil,
		"/usr/bin/rg/ foo":                            nil,
		"rg x | /usr/bin/head -5":                     {"rg x"},
		"../bin/entire graph query --query x":         nil,
		"bin/../entire graph query --query x":         nil,
		"$BIN/entire graph query --query x":           nil,
		"~/bin/rg foo":                                nil,
		"/usr/bin/rgx foo":                            nil,
		"/usr/bin/entire-graph-old query --query x":   nil,
	} {
		var batch codexBatch
		batch.shellBatch(t.Context(), cmd, 0)
		if !reflect.DeepEqual(batch.commands, want) {
			t.Errorf("%q got %#v want %#v", cmd, batch.commands, want)
		}
		if want == nil && strings.Contains(cmd, "entire graph") && !batch.conditional {
			t.Errorf("%q: lookup neither counted nor unconfirmed", cmd)
		}
	}
}

// Exit 2 or 3 from a lookup is an answer, as for Claude Code.
func TestStatsCodexLookupOutcomeIsNotAnError(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "s.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "entire graph impact --symbol X"), codexOutput("a", "Process exited with code 3\nOutput:\nx.go:1 X"),
		codexExec("b", "entire graph neighbors --symbol Y"), codexOutput("b", "Process exited with code 1\nOutput:\nerr"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json", "--no-cache")
	if r.GraphCalls != 2 || r.GraphLocateError != 1 {
		t.Fatalf("lookup outcome: %+v", r)
	}
}

// A recorded command the classifier drops still leaves the output unpriced.
func TestStatsCodexUnclassifiedCommandLeavesOutputUnattributed(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "s.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "sed p f 2> -i; entire graph query x"), codexOutput("a", "f body\nx.go:1"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json", "--no-cache")
	if r.GraphCalls != 1 || r.GraphReturnedBytes != 0 || r.AmbiguousCalls != 1 {
		t.Fatalf("unclassified sibling: %+v", r)
	}
}

func TestStatsCodexDiscoveryReplayCache(t *testing.T) {
	home, repo := t.TempDir(), t.TempDir()
	t.Setenv("CODEX_HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	dir := filepath.Join(home, "sessions", "2026", "12", "22")
	lines := []string{codexHeader("current", repo),
		`{"timestamp":"2030-01-01T00:00:01Z","type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}`,
		`{"timestamp":"2030-01-01T00:00:02Z","type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{"type":"UserMessage","id":"u","content":[{"type":"text","text":"test"}]}}}`,
		`{"timestamp":"2030-01-01T00:00:04Z","type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{"type":"CommandExecution","id":"e1","command":["/bin/bash","-lc","entire graph query --query test"],"status":"completed","aggregated_output":"x.go:1","exit_code":0}}}`,
		`{"timestamp":"2030-01-01T00:00:05Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10,"reasoning_output_tokens":4}}}}`,
	}
	writeTranscript(t, dir, "rollout.jsonl", lines...)
	writeTranscript(t, dir, "replay.jsonl", lines...)
	writeTranscript(t, dir, "subagent.jsonl", codexHeader("sub", repo), codexExec("e1", "cat x.go"), codexOutput("e1", "abc"))
	writeTranscript(t, dir, "elsewhere.jsonl", codexHeader("unrelated", repo+"-other"), codexExec("q", "entire graph def q"))
	for i := 3; i < statsCacheMinTranscripts; i++ {
		writeTranscript(t, dir, fmt.Sprintf("empty-%d.jsonl", i), codexHeader(fmt.Sprint(i), repo))
	}
	args := []string{"--repo", repo, "--since", "all", "--format", "json", "--cache-dir", t.TempDir()}
	cold := runStatsJSON(t, args...)
	if cold.Sessions != 2 || cold.Transcripts != statsCacheMinTranscripts || cold.GraphCalls != 1 || cold.ExplorationCalls != 1 || cold.GraphLocateCensored != 1 || cold.GraphReturnedBytes != 6 || cold.SessionTokens.Total != 110 || cold.SessionsWithSavingsComparison != 0 {
		t.Fatalf("cold: %+v", cold)
	}
	warm := runStatsJSON(t, args...)
	if warm.TranscriptsFromCache != cold.Transcripts {
		t.Fatalf("warm: %+v", warm)
	}
	warm.TranscriptsFromCache = 0
	if !reflect.DeepEqual(warm, cold) || !reflect.DeepEqual(runStatsJSON(t, append(args, "--no-cache")...), cold) {
		t.Fatal("cache changed stats")
	}
	f, err := os.OpenFile(filepath.Join(dir, "subagent.jsonl"), os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = fmt.Fprintln(f, codexExec("new", "rg x .")); err != nil {
		t.Fatal(err)
	}
	if err = f.Close(); err != nil {
		t.Fatal(err)
	}
	updated := runStatsJSON(t, args...)
	if updated.ExplorationCalls != 2 || updated.TranscriptsFromCache != cold.Transcripts-1 {
		t.Fatalf("appended: %+v", updated)
	}
}

func codexStamp(offset time.Duration, line string) string {
	return fmt.Sprintf(`{"timestamp":%q,%s`, statsTime(offset), line[1:])
}

func TestStatsCodexSince(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	old := -48 * time.Hour
	writeTranscript(t, dir, "since.jsonl", codexHeader("s", "/repo"),
		codexStamp(old, codexExec("old", "entire graph impact")),
		codexStamp(old, `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10}}}}`),
		codexStamp(0, codexExec("old", "entire graph impact")), codexStamp(0, codexOutput("old", "old.go:1")),
		codexStamp(0, codexExec("new", "entire graph query")), codexStamp(0, codexOutput("new", "new.go:1")),
		codexStamp(0, `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":180,"cached_input_tokens":110,"output_tokens":30}}}}`))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "1d", "--format", "json")
	if r.GraphCalls != 1 || r.GraphReturnedBytes != 8 || r.SessionTokens != (statsTokens{Input: 30, CacheRead: 50, Output: 20, Total: 100}) {
		t.Fatalf("since: %+v", r)
	}
}

func TestStatsCodexOrphanSince(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	header := codexHeader("s", "/repo")
	// The excerpt sorts first. Only a separate, pre-cutoff transcript
	// identifies its orphan delivery as belonging to an excluded call.
	writeTranscript(t, dir, "a-excerpt.jsonl", header,
		codexStamp(-time.Hour, codexOutput("old", "old.go:1")),
		codexStamp(0, codexExec("new", "entire graph query")),
		codexStamp(0, codexOutput("new", "new.go:1")))
	writeTranscript(t, dir, "z-original.jsonl", header,
		codexStamp(-48*time.Hour, codexExec("old", "entire graph impact")))
	all := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if all.OrphanResults != 1 || all.UnattributedReturnedBytes != 8 || all.IncompleteCalls != 1 {
		t.Fatalf("expected an unmatched delivery before filtering: %+v", all)
	}
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "1d", "--format", "json")
	if r.OrphanResults != 0 || r.UnattributedReturnedBytes != 0 || r.IncompleteCalls != 0 ||
		r.GraphCalls != 1 || r.CreditedGraphCalls != 1 || r.GraphReturnedBytes != 8 {
		t.Fatalf("filtered orphan delivery: %+v", r)
	}
}

func TestStatsCodexPartialUsageReplay(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	header := codexHeader("s", "/repo")
	before := codexStamp(-48*time.Hour, `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10}}}}`)
	after := codexStamp(-time.Hour, `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":200,"cached_input_tokens":110,"output_tokens":30}}}}`)
	// The same endpoint covers 200 input tokens in the excerpt but only the
	// final 100 in the full rollout. Also cover a prefix entirely before --since.
	writeTranscript(t, dir, "excerpt.jsonl", header, after)
	writeTranscript(t, dir, "full.jsonl", header, before, after)
	writeTranscript(t, dir, "prefix.jsonl", header, before)
	for _, tc := range []struct {
		since string
		want  statsTokens
	}{
		{"all", statsTokens{Input: 90, CacheRead: 110, Output: 30, Total: 230}},
		{"1d", statsTokens{Input: 50, CacheRead: 50, Output: 20, Total: 120}},
	} {
		r := runStatsJSON(t, "--sessions-dir", dir, "--since", tc.since, "--format", "json")
		if r.Sessions != 1 || r.SessionTokens != tc.want {
			t.Errorf("since %s: sessions %d tokens %+v, want %+v", tc.since, r.Sessions, r.SessionTokens, tc.want)
		}
	}
	// A child session with the same final counters has no earlier snapshot.
	// A Claude transcript named after the parent also has independent usage.
	writeTranscript(t, dir, "child.jsonl", codexHeader("child", "/repo"), after)
	writeTranscript(t, dir, "s.jsonl",
		usageLine(t, statsTime(-48*time.Hour), 100, 200, 300, 400),
		usageLine(t, statsTime(-time.Hour), 1, 2, 3, 4))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "1d", "--format", "json")
	if r.Sessions != 3 || r.SessionTokens != (statsTokens{Input: 141, CacheRead: 163, CacheWrite: 2, Output: 54, Total: 360}) {
		t.Fatalf("usage leaked across sessions: sessions %d tokens %+v", r.Sessions, r.SessionTokens)
	}
}

func TestStatsCodexNoComparisonForUnsplitOutput(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "batch.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "entire graph query; echo other"), codexOutput("a", "x.go:1\nother"),
		`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"b","input":"await Promise.all([tools.exec_command({cmd:'entire graph impact'}),tools.exec_command({cmd:unknown})])"}}`,
		`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"b","output":{"type":"text","text":"y.go:1\noutput"}}}`,
		codexExec("c", "cat x.go"), codexOutput("c", "read"),
	)
	args := []string{"--sessions-dir", dir, "--since", "all"}
	r := runStatsJSON(t, append(args, "--format", "json")...)
	if r.GraphCalls != 2 || r.ExplorationCalls != 1 || r.CreditedGraphCalls != 0 || r.GraphReturnedBytes != 0 || r.AmbiguousCalls != 2 || r.UnattributedReturnedBytes != 25 || r.SessionsWithSavingsComparison != 0 {
		t.Fatalf("unsplit output: %+v", r)
	}
	var out bytes.Buffer
	if err := runStats(t.Context(), Options{Stdout: &out}, args); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "2 ambiguous calls (25 unattributed bytes)") {
		t.Fatal(out.String())
	}
}

func TestStatsCodexConfinedDiscovery(t *testing.T) {
	home, repo, other := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("CODEX_HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	dir := filepath.Join(home, "sessions")
	sub := filepath.Join(repo, "sub")
	nested := filepath.Join(sub, "nested")
	if err := os.MkdirAll(filepath.Join(nested, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	writeTranscript(t, dir, "sub.jsonl", codexHeader("sub", sub), codexExec("id", "entire graph def sub"))
	writeTranscript(t, dir, "nested.jsonl", codexHeader("nested", nested), codexExec("id", "entire graph def nested"))
	writeTranscript(t, other, "foreign.jsonl", codexHeader("foreign", repo), codexExec("id", "entire graph def foreign"))
	if err := os.Symlink(filepath.Join(other, "foreign.jsonl"), filepath.Join(dir, "linked.jsonl")); err != nil {
		t.Skip(err)
	}
	r := runStatsJSON(t, "--repo", repo, "--since", "all", "--format", "json", "--no-cache")
	if r.Sessions != 1 || r.Transcripts != 1 || r.GraphCalls != 1 {
		t.Fatalf("included unrelated sessions: %+v", r)
	}
}

func TestStatsCodexBatchOccupiesOneWindowSlot(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "test.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "entire graph query"), codexOutput("a", "x.go:1"),
		codexExec("b", "cat a.go; cat b.go; cat c.go; cat d.go; cat e.go"), codexOutput("b", "combined"),
		codexExec("c", "cat x.go"), codexOutput("c", "read"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.GraphLocateReadUnknownSpan != 1 || r.GraphLocateDisplaced != 0 || r.AmbiguousCalls != 5 {
		t.Fatalf("siblings expired the window: %+v", r)
	}
}

func TestStatsCodexSeparateExecutionIDs(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "same-id.jsonl", codexHeader("s", "/repo"),
		codexExec("process", "entire graph query"),
		codexOutput("process", "Process running with session ID 7\nOutput:\nx."),
		`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"wrapper","input":"text((await tools.exec_command({cmd:'cat b.go'})).output)"}}`,
		`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"wrapper","output":{"type":"text","text":"Script running with cell ID 7\nOutput:\nbo"}}}`,
		codexCall("poll", "write_stdin", `{"session_id":7,"chars":""}`),
		codexOutput("poll", "Process exited with code 0\nOutput:\ngo:3"),
		codexCall("cell", "wait", `{"cell_id":"7"}`),
		codexOutput("cell", "Script completed\nOutput:\ndy"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.IncompleteCalls != 0 || r.GraphCalls != 1 || r.ExplorationCalls != 1 || r.GraphReturnedBytes != 6 || r.ExplorationReturnedBytes != 4 || r.GraphLocateCensored != 1 {
		t.Fatalf("colliding executions: %+v", r)
	}
}

// A lookup only in a branch is a possible call: its output is reported
// unattributed, never dropped.
func TestStatsCodexBranchOnlyWrapper(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "wrapper.jsonl", codexHeader("s", "/repo"),
		fmt.Sprintf(`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"wrapped","input":%q}}`, `if (true) text(await tools.exec_command({cmd:'entire graph query'}))`),
		`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"wrapped","output":{"type":"text","text":"f.go:3"}}}`)
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.Sessions != 1 || r.GraphCalls != 0 || r.UnconfirmedBatches != 1 || r.UnattributedReturnedBytes != 6 {
		t.Fatalf("branch-only wrapper: %+v", r)
	}
}

func TestStatsCodexMixedProducers(t *testing.T) {
	t.Parallel()
	for name, script := range map[string]string{
		"extra":        `text(await tools.exec_command({cmd:"entire graph query"})); text("other")`,
		"conditional":  `text(await tools.exec_command({cmd:"entire graph query"})); if (cond) text(await tools.exec_command({cmd:"cat f.go"}))`,
		"shortCircuit": `text(await tools.exec_command({cmd:"entire graph query"})); cond && text("other")`,
		"dynamic":      `text(await tools.exec_command({cmd:"entire graph query"})); await emitOther()`,
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			writeTranscript(t, dir, "wrapper.jsonl", codexHeader("s", "/repo"),
				fmt.Sprintf(`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"wrapped","input":%q}}`, script),
				`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"wrapped","output":{"type":"text","text":"f.go:3\nother"}}}`)
			r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
			if name == "conditional" {
				// A branch in the wrapper may stop it, so no call is confirmed.
				if r.GraphCalls != 0 || r.ExplorationCalls != 0 || r.UnconfirmedBatches != 1 || r.UnattributedReturnedBytes != 12 {
					t.Fatalf("branch in wrapper: %+v", r)
				}
				return
			}
			if r.GraphCalls != 1 || r.ExplorationCalls != 0 || r.CreditedGraphCalls != 0 || r.AmbiguousCalls != 1 || r.UnattributedReturnedBytes != 12 {
				t.Fatalf("mixed wrapper: %+v", r)
			}
		})
	}
}

func TestStatsCodexSubstitutionAndHeredoc(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "mixed.jsonl", codexHeader("s", "/repo"),
		codexExec("consumer", "cat $(entire graph query)"), codexOutput("consumer", "abc"),
		codexExec("heredoc", "cat <<'EOF'\nentire graph impact\nEOF\nentire graph neighbors"), codexOutput("heredoc", "x.go:3"),
		codexExec("exit", "exit 0; entire graph query; cat x.go"),
		codexExec("fail", "set -e; false; entire graph query; cat x.go"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	// None of these shapes is allowed, so every lookup is unconfirmed.
	if r.GraphCalls != 0 || r.ExplorationCalls != 0 || r.UnconfirmedBatches != 4 || r.AmbiguousCalls != 0 || r.UnattributedReturnedBytes != 9 || r.IncompleteCalls != 0 {
		t.Fatalf("mixed/unreachable shell: %+v", r)
	}
}

func TestStatsCodexRicherReplay(t *testing.T) {
	t.Parallel()
	for _, name := range []string{"a", "z"} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			header, query, result := codexHeader("s", "/repo"), codexExec("q", "entire graph query"), codexOutput("q", "x.go:1")
			const usage = `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10}}}}`
			writeTranscript(t, dir, "m.jsonl", header, query, result, usage)
			writeTranscript(t, dir, name+".jsonl", header, query, result, codexExec("r", "cat x.go"), codexOutput("r", "abc"), usage)
			batch := codexExec("b", "rg x; cat x")
			writeTranscript(t, dir, "b-short.jsonl", codexHeader("second", "/repo"), batch)
			writeTranscript(t, dir, "b-whole.jsonl", codexHeader("second", "/repo"), batch, codexOutput("b", "abc"))
			for _, since := range []string{"all", "1d"} {
				r := runStatsJSON(t, "--sessions-dir", dir, "--since", since, "--format", "json")
				if r.Sessions != 2 || r.SessionTokens.Total != 110 || r.GraphCalls != 1 || r.ExplorationCalls != 3 || r.GraphLocateReadUnknownSpan != 1 || r.GraphLocateCensored != 0 || r.IncompleteCalls != 0 || r.AmbiguousCalls != 2 || r.UnattributedReturnedBytes != 3 {
					t.Fatalf("replay: %+v", r)
				}
			}
		})
	}
}

func TestStatsCodexLeavesLiveClaudeOutputAlone(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "live.jsonl", toolUseLine(t, statsTime(0), "Bash", "pending", map[string]any{"command": "entire graph query"}))
	args := []string{"--sessions-dir", dir, "--since", "all"}
	r := runStatsJSON(t, append(args, "--format", "json")...)
	if r.GraphCalls != 1 || r.IncompleteCalls != 0 {
		t.Fatalf("unexpected Claude counters: %+v", r)
	}
	var out bytes.Buffer
	if err := runStats(t.Context(), Options{Stdout: &out}, args); err != nil {
		t.Fatal(err)
	}
	if got := out.String(); got != statsPrefix+" observed follow-up: no graph locate results\n" {
		t.Fatalf("Claude output changed: %q", got)
	}
}

func TestStatsCodexDivergingReplays(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	header := codexHeader("s", "/repo")
	batch := codexExec("b", "rg x; cat y")
	query := codexExec("q", "entire graph query")
	partial := "Process running with session ID 7\nOutput:\n"
	writeTranscript(t, dir, "a.jsonl", header, batch, query, codexOutput("q", partial+"small"), codexExec("noise", "true"), codexOutput("noise", ""), codexExec("noise2", "true"))
	writeTranscript(t, dir, "b.jsonl", header, batch, codexOutput("b", "unsplit"), query, codexOutput("q", partial+"longer"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.Sessions != 1 || r.IncompleteCalls != 1 || r.PartialReturnedBytes != 6 || r.AmbiguousCalls != 2 || r.UnattributedReturnedBytes != 7 || r.CreditedGraphCalls != 0 {
		t.Fatalf("diverging copies: %+v", r)
	}
}

func TestStatsCodexDroppedLookupLeavesOutputUnattributed(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "dropped.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "set -e; rg x; entire graph query"), codexOutput("a", "hit\nx.go:1"),
		codexExec("b", "rg y && entire graph impact"), codexOutput("b", "y.go:2"),
		// The echo may run, so its line is not the lookup's result.
		codexExec("c", "set -e; entire graph query --query Q; echo src/extra.go:9"), codexOutput("c", "q.go:1 Q\nsrc/extra.go:9"),
		// set is outside the allowed shapes, so the pipeline is unconfirmed.
		codexExec("d", "set -e; cd sub; entire graph query --repo . --query Q | head"), codexOutput("d", "q.go:1 Q"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.ExplorationCalls != 0 || r.GraphCalls != 0 || r.GraphReturnedBytes != 0 || r.ExplorationReturnedBytes != 0 || r.AmbiguousCalls != 0 || r.UnattributedReturnedBytes != 47 || r.UnconfirmedBatches != 4 {
		t.Fatalf("dropped lookup: %+v", r)
	}
}

func TestStatsCodexRedirectedOutputIsUnattributed(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	writeTranscript(t, dir, "redirect.jsonl", codexHeader("s", "/repo"),
		codexExec("a", "cat <<'END'\nif n > 0 { x -> y }\nEND\nentire graph query --query foo"), codexOutput("a", "if n > 0 { x -> y }\nx.go:3"),
		codexExec("b", "entire graph query --query foo > q.json; cat q.json"), codexOutput("b", "x.go:1"))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.GraphCalls != 1 || r.ExplorationCalls != 1 || r.GraphReturnedBytes != 0 || r.ExplorationReturnedBytes != 0 || r.AmbiguousCalls != 2 || r.UnconfirmedBatches != 1 || r.UnattributedReturnedBytes != 32 {
		t.Fatalf("redirected output: %+v", r)
	}
}

func TestStatsCodexWrappedWorkdir(t *testing.T) {
	t.Parallel()
	repo, dir := t.TempDir(), t.TempDir()
	sub := filepath.Join(repo, "sub")
	if err := os.Mkdir(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(sub, "x.go"), []byte(strings.Repeat("x", 100)), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(repo, "x.go"), []byte(strings.Repeat("x", 300)), 0o600); err != nil {
		t.Fatal(err)
	}
	input, err := json.Marshal(fmt.Sprintf("text((await tools.exec_command({cmd:'entire graph query --repo .', workdir:%q})).output)", sub))
	if err != nil {
		t.Fatal(err)
	}
	writeTranscript(t, dir, "workdir.jsonl", codexHeader("s", repo),
		fmt.Sprintf(`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"w","input":%s}}`, input),
		`{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"w","output":{"type":"text","text":"x.go:1"}}}`)
	r := runStatsJSON(t, "--repo", repo, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.GraphCalls != 1 || r.GraphReturnedBytes != 6 || r.GrossCoveredBytes != 94 {
		t.Fatalf("wrapped workdir: %+v", r)
	}
}

func TestStatsCodexConditionalAndWorkingDirectory(t *testing.T) {
	t.Parallel()
	repo, dir := t.TempDir(), t.TempDir()
	sub := filepath.Join(repo, "sub")
	if err := os.Mkdir(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(sub, "x.go"), []byte(strings.Repeat("x", 100)), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(repo, "x.go"), []byte(strings.Repeat("x", 300)), 0o600); err != nil {
		t.Fatal(err)
	}
	writeTranscript(t, dir, "cwd.jsonl", codexHeader("s", repo),
		codexExec("a", "cd sub; entire graph query --repo ."), codexOutput("a", "x.go:1"),
		codexExec("b", "cd $UNKNOWN; entire graph query --repo ."), codexOutput("b", "x.go:2"),
		codexExec("c", "cd sub && entire graph query --repo ."), codexOutput("c", "x.go:3"))
	r := runStatsJSON(t, "--repo", repo, "--sessions-dir", dir, "--since", "all", "--format", "json")
	// A cd to a variable is not neutral, so the lookup after it is unconfirmed.
	// A cd before && moves the rest of its list, so both lookups cover bytes.
	if r.GraphCalls != 2 || r.GrossCoveredBytes != 188 || r.UnconfirmedBatches != 1 || r.UnattributedReturnedBytes != 6 || r.GraphReturnedBytes != 12 {
		t.Fatalf("cwd attribution: %+v", r)
	}
}

func TestStatsCodexRolloutLimit(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	path := filepath.Join(dir, "large.jsonl")
	writeTranscript(t, dir, "large.jsonl", codexHeader("s", "/repo"), codexExec("q", "entire graph query"))
	file, ok := transcriptFileAt(path, "s")
	if !ok {
		t.Fatal("missing test file")
	}
	if raw, large := readCodexRollout(file, file.size); large || int64(len(raw)) != file.size {
		t.Fatal("exact limit rejected")
	}
	if raw, large := readCodexRollout(file, file.size-1); !large || raw != nil {
		t.Fatal("oversized file not rejected")
	}
	file.size = 1 // a file appended after enumeration
	if raw, large := readCodexRollout(file, 5); !large || raw != nil {
		t.Fatal("concurrent growth escaped limit")
	}
	// A sparse rollout exercises the real limit without allocating its contents.
	if err := os.Truncate(path, codexRolloutLimit+1); err != nil {
		t.Fatal(err)
	}
	args := []string{"--since", "all", "--sessions-dir", dir}
	r := runStatsJSON(t, append(args, "--format", "json")...)
	if r.OversizedCodexTranscripts != 1 || r.Transcripts != 0 || r.GraphCalls != 0 {
		t.Fatalf("oversize report: %+v", r)
	}
	for _, verbose := range []bool{false, true} {
		var out bytes.Buffer
		flags := args
		if verbose {
			flags = append(flags, "--verbose")
		}
		if err := runStats(t.Context(), Options{Stdout: &out}, flags); err != nil || !strings.Contains(out.String(), "skipped 1 Codex rollout") {
			t.Fatalf("oversize text: %q, %v", out.String(), err)
		}
	}
	if err := runStats(t.Context(), Options{Stdout: &bytes.Buffer{}}, []string{"--transcript", path, "--since", "all"}); err == nil || !strings.Contains(err.Error(), "smaller transcript") {
		t.Fatalf("expected actionable size error, got %v", err)
	}
}

func TestStatsCodexPruneBeforeDiscovery(t *testing.T) {
	home, repo := t.TempDir(), t.TempDir()
	t.Setenv("CODEX_HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	dir := filepath.Join(home, "sessions")
	writeTranscript(t, dir, "old.jsonl", codexHeader("old", repo), codexExec("o", "entire graph query"))
	writeTranscript(t, dir, "new.jsonl", codexHeader("new", repo), codexExec("n", "entire graph query"))
	old := time.Now().Add(-48 * time.Hour)
	if err := os.Chtimes(filepath.Join(dir, "old.jsonl"), old, old); err != nil {
		t.Fatal(err)
	}
	r := runStatsJSON(t, "--repo", repo, "--since", "1d", "--format", "json")
	if r.TranscriptsConsidered != 1 || r.IncompleteCalls != 1 {
		t.Fatalf("mtime pruning: %+v", r)
	}
	if got := deliverySummary(r); strings.Contains(got, "0 ambiguous") || strings.Contains(got, "0 partial") {
		t.Fatalf("printed empty counters: %s", got)
	}
}

func TestStatsCodexDiscoveryKeepsOlderRolloutOfActiveSession(t *testing.T) {
	home, repo := t.TempDir(), t.TempDir()
	t.Setenv("CODEX_HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	dir := filepath.Join(home, "sessions")
	const session, other = "0199a1b2-0000-7000-8000-000000000001", "0199a1b2-0000-7000-8000-000000000002"
	header := codexHeader(session, repo)
	// Only the older rollout holds the usage baseline and the call that the
	// excerpt's first delivery answers.
	writeTranscript(t, dir, "rollout-2026-12-20T10-00-00-"+session+".jsonl", header,
		codexStamp(-48*time.Hour, `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":10}}}}`),
		codexStamp(-48*time.Hour, codexExec("old", "entire graph impact")))
	writeTranscript(t, dir, "rollout-2026-12-22T10-00-00-"+session+".jsonl", header,
		codexStamp(-time.Hour, codexOutput("old", "old.go:1")),
		codexStamp(-time.Hour, `{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":200,"cached_input_tokens":110,"output_tokens":30}}}}`),
		codexStamp(0, codexExec("new", "entire graph query")), codexStamp(0, codexOutput("new", "new.go:1")))
	// A rollout named after another session is never opened, so a header
	// that claims the active session cannot pull it in.
	writeTranscript(t, dir, "rollout-2026-12-20T09-00-00-"+other+".jsonl", header,
		codexStamp(-48*time.Hour, codexExec("o", "entire graph query")))
	old := time.Now().Add(-48 * time.Hour)
	for _, name := range []string{"rollout-2026-12-20T10-00-00-" + session + ".jsonl", "rollout-2026-12-20T09-00-00-" + other + ".jsonl"} {
		if err := os.Chtimes(filepath.Join(dir, name), old, old); err != nil {
			t.Fatal(err)
		}
	}
	r := runStatsJSON(t, "--repo", repo, "--since", "1d", "--format", "json", "--no-cache")
	if r.Sessions != 1 || r.TranscriptsConsidered != 2 || r.OrphanResults != 0 || r.UnattributedReturnedBytes != 0 || r.GraphCalls != 1 || r.GraphReturnedBytes != 8 ||
		r.SessionTokens != (statsTokens{Input: 50, CacheRead: 50, Output: 20, Total: 120}) {
		t.Fatalf("older rollout of an active session: %+v", r)
	}
}

func TestCodexNamesActiveSession(t *testing.T) {
	t.Parallel()
	active := map[string]bool{"codex\x00abc-1": true, "codex\x00" + filepath.Join("x", "y.jsonl"): true}
	for name, want := range map[string]bool{
		filepath.Join("2026", "12", "rollout-2026-12-20T10-00-00-abc-1.jsonl"): true,
		"abc-1.jsonl": true,
		"rollout-2026-12-20T10-00-00-abc-12.jsonl": false,
		"rollout-2026-12-20T10-00-00-xabc-1.jsonl": false,
		"y.jsonl": false,
	} {
		if got := codexNamesActiveSession(name, active); got != want {
			t.Errorf("%s: got %v", name, got)
		}
	}
}

func TestStatsCodexNarrowWindowKeepsPrunedMemo(t *testing.T) {
	home, repo := t.TempDir(), t.TempDir()
	t.Setenv("CODEX_HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	dir := filepath.Join(home, "sessions")
	writeTranscript(t, dir, "old.jsonl", codexHeader("old", repo), codexExec("o", "entire graph query"))
	old := time.Now().Add(-48 * time.Hour)
	if err := os.Chtimes(filepath.Join(dir, "old.jsonl"), old, old); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < statsCacheMinTranscripts; i++ {
		writeTranscript(t, dir, fmt.Sprintf("new-%d.jsonl", i), codexHeader(fmt.Sprint(i), repo))
	}
	cache := t.TempDir()
	all := []string{"--repo", repo, "--since", "all", "--format", "json", "--cache-dir", cache}
	if cold := runStatsJSON(t, all...); cold.Transcripts != statsCacheMinTranscripts+1 {
		t.Fatalf("cold: %+v", cold)
	}
	if narrow := runStatsJSON(t, "--repo", repo, "--since", "1d", "--format", "json", "--cache-dir", cache); narrow.TranscriptsConsidered != statsCacheMinTranscripts {
		t.Fatalf("narrow: %+v", narrow)
	}
	if warm := runStatsJSON(t, all...); warm.TranscriptsFromCache != statsCacheMinTranscripts+1 {
		t.Fatalf("narrow window evicted pruned summaries: %+v", warm)
	}
}

func TestStatsCodexOrphanResults(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	header := codexHeader("s", "/repo")
	line := codexOutput("q", "x.go:1")
	wrongShape := `{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"q","output":{"type":"text","text":"x.go:1"}}}`
	writeTranscript(t, dir, "a.jsonl", header, line, line, wrongShape)
	writeTranscript(t, dir, "b.jsonl", header, wrongShape, line)
	for i := 2; i < statsCacheMinTranscripts; i++ {
		writeTranscript(t, dir, fmt.Sprintf("empty-%d.jsonl", i), header)
	}
	args := []string{"--sessions-dir", dir, "--since", "all", "--format", "json", "--cache-dir", t.TempDir()}
	r := runStatsJSON(t, args...)
	if r.Sessions != 1 || r.OrphanResults != 2 || r.UnattributedReturnedBytes != 12 || r.CreditedGraphCalls != 0 || r.GraphCalls != 0 || r.GraphReturnedBytes != 0 || !strings.Contains(deliverySummary(r), "2 orphan results") {
		t.Fatalf("unpaired deliveries: %+v", r)
	}
	writeTranscript(t, dir, "c.jsonl", header, codexExec("q", "entire graph query"), wrongShape)
	r = runStatsJSON(t, args...)
	if r.OrphanResults != 2 || r.UnattributedReturnedBytes != 12 || r.IncompleteCalls != 1 || r.GraphCalls != 1 || r.CreditedGraphCalls != 0 || r.GraphReturnedBytes != 0 {
		t.Fatalf("wrong shape paired with a call: %+v", r)
	}
	writeTranscript(t, dir, "d.jsonl", header, codexExec("q", "entire graph query"), line)
	r = runStatsJSON(t, args...)
	if r.OrphanResults != 1 || r.UnattributedReturnedBytes != 6 || r.IncompleteCalls != 0 || r.CreditedGraphCalls != 1 || r.GraphReturnedBytes != 6 {
		t.Fatalf("exact delivery replay: %+v", r)
	}
	warm := runStatsJSON(t, args...)
	if warm.TranscriptsFromCache != warm.Transcripts || warm.Transcripts == 0 {
		t.Fatalf("uncached replay: %+v", warm)
	}
	warm.TranscriptsFromCache = 0
	if !reflect.DeepEqual(warm, runStatsJSON(t, append(args, "--no-cache")...)) {
		t.Fatal("delivery replay changed with a warm cache")
	}
}

func TestStatsCodexConflictingSnapshot(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	lines := []string{codexHeader("s", "/repo"),
		`{"type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}`,
		`{"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{"type":"UserMessage","id":"u","content":[{"type":"text","text":"test"}]}}}`,
		`{"type":"event_msg","payload":{"type":"item_started","turn_id":"t1","item":{"type":"CommandExecution","id":"q","command":["bash","-lc","entire graph query"],"aggregated_output":"x.go:"}}}`,
		`{"type":"event_msg","payload":{"type":"item_completed","turn_id":"t1","item":{"type":"CommandExecution","id":"q","command":["bash","-lc","entire graph query"],"status":"completed","aggregated_output":"y.go:3","exit_code":0}}}`,
	}
	writeTranscript(t, dir, "first.jsonl", lines...)
	writeTranscript(t, dir, "copy.jsonl", lines...)
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.GraphCalls != 1 || r.CreditedGraphCalls != 0 || r.GraphReturnedBytes != 0 || r.PartialReturnedBytes != 5 || r.IncompleteCalls != 1 || r.ConflictingSnapshots != 1 || r.UnattributedReturnedBytes != 0 || !strings.Contains(deliverySummary(r), "1 conflicting snapshot") {
		t.Fatalf("non-prefix completion: %+v", r)
	}
}

func TestStatsCodexRepeatedNotifications(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	notification := `{"timestamp":"a","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"w","output":{"type":"text","text":"hello"}}}`
	writeTranscript(t, dir, "wrapper.jsonl", codexHeader("s", "/repo"),
		`{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"w","input":"text(await tools.exec_command({cmd:'entire graph query'})); notify('hello')"}}`,
		notification, notification, strings.Replace(notification, `"a"`, `"b"`, 1))
	r := runStatsJSON(t, "--sessions-dir", dir, "--since", "all", "--format", "json")
	if r.GraphCalls != 1 || r.CreditedGraphCalls != 0 || r.GraphReturnedBytes != 0 || r.AmbiguousCalls != 1 || r.UnattributedReturnedBytes != 10 || r.OrphanResults != 0 {
		t.Fatalf("repeated notifications: %+v", r)
	}
}

func TestStatsCodexCancelledSummaryIsNotCached(t *testing.T) {
	t.Parallel()
	path := filepath.Join(t.TempDir(), "rollout.jsonl")
	data := codexHeader("cancel", "/repo") + "\n" + codexExec("x", "rg a; rg b") + "\n" + codexOutput("x", "text") + "\n"
	if err := os.WriteFile(path, []byte(data), 0600); err != nil {
		t.Fatal(err)
	}
	file := transcriptFile{codex: true, path: path, identity: path, size: int64(len(data))}
	c := newStatsCollector()
	c.cache = &statsCache{entries: map[string]fileSummary{}}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, ok := c.loadTranscript(ctx, file); ok || len(c.cache.entries) > 0 {
		t.Fatal("cancelled summary was accepted or cached")
	}
	item, ok := c.loadTranscript(t.Context(), file)
	if !ok || item.cached {
		t.Fatal("fresh retry did not parse the transcript")
	}
	c.countTranscript(item)
	if c.fromCache != 0 {
		t.Fatalf("fresh retry counted %d cache hits, want zero", c.fromCache)
	}
}
