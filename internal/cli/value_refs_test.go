package cli

import (
	"bytes"
	"encoding/json"
	"os/exec"
	"runtime"
	"slices"
	"sort"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// valueRefFixture is a Go function reached once by a call and six times as a value. The graph
// lists only the call in the default caller view.
const valueRefFixture = `package vref

func target(x int) int { return x + 1 }

var pkgAlias = target

var table = map[string]func(int) int{"t": target}

type holder struct{ fn func(int) int }

func apply(f func(int) int, v int) int { return f(v) }

func passesArg() int { return apply(target, 2) }

func storesStruct() holder { return holder{fn: target} }

func assignsLocal() int {
	g := target
	return g(3)
}

func storesMap() map[string]func(int) int {
	return map[string]func(int) int{"x": target}
}

func directCall() int { return target(4) }

// unused is reached only as a value, recorded in the full profile.
func unused() int { return 0 }

var onlyValue = unused
`

func runValueRefCommand(t *testing.T, repo string, args ...string) string {
	t.Helper()
	var out bytes.Buffer
	if err := Run(t.Context(), Options{Version: "0.1.0", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args); err != nil {
		t.Fatal(err)
	}
	return out.String()
}

func valueRefWarning(t *testing.T, warnings []sem.ProviderWarning) (sem.ProviderWarning, bool) {
	t.Helper()
	found := 0
	var match sem.ProviderWarning
	for _, warning := range warnings {
		if warning.Code == valueReferenceDisclosureCode {
			found++
			match = warning
		}
	}
	if found > 1 {
		t.Fatalf("disclosure emitted %d times: %#v", found, warnings)
	}
	return match, found == 1
}

const targetSelfCheck = `grep -rnE '(^|[^A-Za-z0-9_])target([^(A-Za-z0-9_]|$)' --include='*.go' .`

func TestNeighborsGoValueReferences(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "vref.go", valueRefFixture)
	var response neighborResponse
	output := runValueRefCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "target", "--direction", "in", "--relation", "X-ENTIRE:REFERENCES", "--format", "json")
	if err := json.Unmarshal([]byte(output), &response); err != nil {
		t.Fatal(err)
	}
	if len(response.Matches) != 1 {
		t.Fatalf("expected one target, got %s", output)
	}
	// The two package initializers share a file edge. Full Rust snapshots
	// also link arguments, stored values and the initializer in g := target.
	var names []string
	files := 0
	for _, edge := range response.Matches[0].Incoming {
		if edge.Relation != "X-ENTIRE:REFERENCES" {
			t.Fatalf("unexpected relation: %+v", edge)
		}
		if edge.Endpoint.Kind == "file" {
			files++
		} else {
			names = append(names, edge.Endpoint.Name)
		}
	}
	sort.Strings(names)
	want := ""
	if sem.RustEngineEnabled() {
		want = "assignsLocal,passesArg,storesMap,storesStruct"
	}
	if files != 1 || strings.Join(names, ",") != want {
		t.Fatalf("expected one file and functions %q, got %s", want, output)
	}
}

func TestNeighborsDisclosesUnmodelledValueReferencesForGoFunction(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	write(t, repo, "vref.go", valueRefFixture)

	var response neighborResponse
	if err := json.Unmarshal([]byte(runValueRefCommand(t, repo,
		"neighbors", "--repo", repo, "--symbol", "target", "--direction", "in", "--format", "json",
	)), &response); err != nil {
		t.Fatal(err)
	}
	// The six value uses must remain separate from the one direct call.
	if len(response.Matches) != 1 || len(response.Matches[0].Incoming) != 1 ||
		response.Matches[0].Incoming[0].Endpoint.Name != "directCall" {
		t.Fatalf("premise: target must have exactly the one call edge from directCall, got %#v", response.Matches)
	}
	warning, ok := valueRefWarning(t, response.Warnings)
	if !ok {
		t.Fatalf("JSON warnings carry no %s for a Go function: %#v", valueReferenceDisclosureCode, response.Warnings)
	}
	if !strings.Contains(warning.Detail, targetSelfCheck) || warning.Severity != "info" ||
		!strings.Contains(warning.EffectOnCompleteness, "passed as an argument") {
		t.Fatalf("disclosure lacks the self-check or the effect: %#v", warning)
	}
	for _, scoped := range response.CompletenessScope.InScopeWarnings {
		if scoped.Code == valueReferenceDisclosureCode {
			t.Fatalf("query-scoped disclosure leaked into the snapshot completeness scope: %#v", scoped)
		}
	}

	const budget = 4096
	agent := runValueRefCommand(t, repo,
		"neighbors", "--repo", repo, "--symbol", "target", "--direction", "in",
		"--format", "agent", "--max-context-bytes", "4096",
	)
	if len(agent) > budget {
		t.Fatalf("agent output is %d bytes, over the %d budget:\n%s", len(agent), budget, agent)
	}
	callers := strings.Index(agent, "Callers:\n")
	note := strings.Index(agent, "Value refs outside callers: "+targetSelfCheck)
	if callers < 0 || note < callers {
		t.Fatalf("agent output must carry the disclosure after the callers list:\n%s", agent)
	}
	// The completeness banner counts snapshot diagnostics; the disclosure is not one.
	if strings.Contains(agent, valueReferenceDisclosureCode) || strings.Contains(agent, "Completeness:") {
		t.Fatalf("disclosure was reported as a snapshot diagnostic:\n%s", agent)
	}
}

func TestNeighborsValueReferenceDisclosureSurvivesCompaction(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	write(t, repo, "vref.go", valueRefFixture)
	var response neighborResponse
	if err := json.Unmarshal([]byte(runValueRefCommand(t, repo,
		"neighbors", "--repo", repo, "--symbol", "target", "--direction", "in", "--format", "json",
	)), &response); err != nil {
		t.Fatal(err)
	}
	var full bytes.Buffer
	if err := writeAgentNeighborsFull(&full, response); err != nil {
		t.Fatal(err)
	}
	for _, testCase := range []struct {
		budget int
		want   string
	}{
		{budget: full.Len() - 1, want: "Value refs outside callers: " + targetSelfCheck},
		{budget: 200, want: "!value-refs-unmodelled: " + targetSelfCheck},
		{budget: 100, want: "!value-refs-unmodelled\n"},
	} {
		var out bytes.Buffer
		if err := writeAgentNeighborsBounded(&out, response, testCase.budget); err != nil {
			t.Fatal(err)
		}
		got := out.String()
		if !strings.HasPrefix(got, "!output-truncated") {
			t.Fatalf("budget %d did not take the compact path:\n%s", testCase.budget, got)
		}
		if len(got) > testCase.budget {
			t.Fatalf("budget %d: compact output is %d bytes:\n%s", testCase.budget, len(got), got)
		}
		if !strings.Contains(got, testCase.want) {
			t.Fatalf("budget %d dropped the disclosure (want %q):\n%s", testCase.budget, testCase.want, got)
		}
	}
}

func TestValueReferenceDisclosureOnlyWhereItCanMatter(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	write(t, repo, "vref.go", valueRefFixture)
	write(t, repo, "py/target.py", "def pytarget(x):\n    return x\n\nalias = pytarget\n\ndef caller():\n    return pytarget(1)\n")
	for _, testCase := range []struct {
		name string
		args []string
	}{
		{name: "direction out has no callers", args: []string{"--symbol", "target", "--direction", "out"}},
		{name: "Go struct type is not a function", args: []string{"--symbol", "holder", "--direction", "in"}},
		{name: "Python function", args: []string{"--symbol", "pytarget", "--direction", "in"}},
		{name: "relation other than CALLS", args: []string{"--symbol", "target", "--direction", "in", "--relation", "USES_TYPE"}},
	} {
		args := append([]string{"neighbors", "--repo", repo, "--format", "json"}, testCase.args...)
		var response neighborResponse
		if err := json.Unmarshal([]byte(runValueRefCommand(t, repo, args...)), &response); err != nil {
			t.Fatal(err)
		}
		if len(response.Matches) != 1 {
			t.Fatalf("%s: premise: want one focus, got %#v", testCase.name, response.Matches)
		}
		if warning, ok := valueRefWarning(t, response.Warnings); ok {
			t.Fatalf("%s: disclosure emitted where it cannot apply: %#v", testCase.name, warning)
		}
		agentArgs := append([]string{"neighbors", "--repo", repo, "--format", "agent"}, testCase.args...)
		if agent := runValueRefCommand(t, repo, agentArgs...); strings.Contains(agent, "Value refs outside callers") {
			t.Fatalf("%s: agent disclosure emitted where it cannot apply:\n%s", testCase.name, agent)
		}
	}
}

func TestImpactDisclosesUnmodelledValueReferences(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	write(t, repo, "vref.go", valueRefFixture)

	var response impactResponse
	if err := json.Unmarshal([]byte(runValueRefCommand(t, repo,
		"impact", "--repo", repo, "--symbol", "target", "--format", "json",
	)), &response); err != nil {
		t.Fatal(err)
	}
	if warning, ok := valueRefWarning(t, response.Warnings); !ok || !strings.Contains(warning.Detail, targetSelfCheck) {
		t.Fatalf("impact JSON lacks the disclosure: %#v", response.Warnings)
	}

	text := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "target", "--max-context-bytes", "4096")
	if len(text) > 4096 {
		t.Fatalf("impact text is %d bytes, over budget:\n%s", len(text), text)
	}
	summary := strings.Index(text, "Summary:\n")
	note := strings.Index(text, "- Value refs outside callers: "+targetSelfCheck)
	sections := strings.Index(text, "Callers (")
	if summary < 0 || note < summary || sections < note {
		t.Fatalf("impact text must carry the disclosure in the summary, above the sections:\n%s", text)
	}
	if strings.Contains(text, "Diagnostics: "+valueReferenceDisclosureCode) {
		t.Fatalf("disclosure was reported as a snapshot diagnostic:\n%s", text)
	}

	// A file initializer supplies evidence independently of the caller walk.
	full := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "unused", "--profile", "full")
	if !strings.Contains(full, "References (1)") || strings.Contains(full, impactDegenerateMarker) {
		t.Fatalf("full impact omitted the file initializer:\n%s", full)
	}
	// Fast Go snapshots have no value edges. Keep the disclosure after
	// the marker line so the reader knows where to check for uses.
	degenerate := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "unused", "--profile", "fast")
	lines := strings.Split(strings.TrimLeft(degenerate, "\n"), "\n")
	if len(lines) < 2 || !strings.HasPrefix(lines[0], impactDegenerateMarker+": unused has ") ||
		!strings.HasPrefix(lines[1], "Value refs outside callers: grep -rnE '(^|[^A-Za-z0-9_])unused(") {
		t.Fatalf("degenerate impact must keep its marker line and follow it with the disclosure:\n%s", degenerate)
	}
}

// The self-check has to find what the graph misses. A reference at the end of a line is the common
// shape (`var x = f`), and a pattern that requires a character after the name never matches it.
func TestValueReferenceSelfCheckFindsEveryValueReferenceAndNoCall(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the self-check is a POSIX grep command line")
	}
	t.Parallel()
	if _, err := exec.LookPath("grep"); err != nil {
		t.Skip("grep not on PATH")
	}
	repo := t.TempDir()
	write(t, repo, "vref.go", valueRefFixture)
	// Run exactly the line a reader is told to run, through a shell, from the repository root.
	command := valueReferenceGrep("target")
	cmd := exec.Command("sh", "-c", command)
	cmd.Dir = repo
	out, err := cmd.Output()
	if err != nil {
		t.Fatalf("%s: %v", command, err)
	}
	var lines []string
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		_, rest, _ := strings.Cut(line, "vref.go:")
		number, _, _ := strings.Cut(rest, ":")
		lines = append(lines, number)
	}
	sort.Strings(lines)
	want := []string{"13", "15", "18", "23", "5", "7"}
	if strings.Join(lines, ",") != strings.Join(want, ",") {
		t.Fatalf("self-check matched lines %v, want the six value references %v (and not the call on 26):\n%s", lines, want, out)
	}
}

func TestCompletenessBannerDoesNotCountTheDisclosure(t *testing.T) {
	t.Parallel()
	snapshotWarning := sem.ProviderWarning{Code: "W_SNAPSHOT", Severity: "warning"}
	disclosure, ok := valueReferenceDisclosure(neighborEndpoint{Name: "target", Kind: "function", Language: "Go"})
	if !ok {
		t.Fatal("premise: a Go function gets the disclosure")
	}
	response := neighborResponse{
		Warnings:        []sem.ProviderWarning{snapshotWarning, disclosure},
		PartialFailures: []sem.PartialFailure{},
		Stats:           sem.ProviderStats{CompletenessLevel: "ok"},
		CompletenessScope: completenessScope{
			Language: "Go", LanguageFiles: 1, Level: "ok",
			InScopeWarnings: []sem.ProviderWarning{snapshotWarning},
		},
	}
	var out bytes.Buffer
	writeAgentNeighborCompleteness(&out, response)
	if !strings.Contains(out.String(), "; 1 total diagnostic in this snapshot)") {
		t.Fatalf("banner must count only the snapshot's own diagnostic:\n%s", out.String())
	}
}

func TestImpactJavaScriptFunctionValues(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("JavaScript value references require the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "use.js", `
function fn() {}
function pass() { register(fn); }
function store() { return { handler: fn }; }
function fallback(opts) { return opts.fn ?? fn; }
function shadow(fn) { register(fn); }
function direct() { fn(); }
function onlyValue() {}
function table() { return {onlyValue}; }
function outer() { const cb = () => {}; register(cb); }
`)
	impact := func(name string, flags ...string) impactResponse {
		t.Helper()
		args := []string{"impact", "--repo", repo, "--symbol", name, "--format", "json"}
		var response impactResponse
		if err := json.Unmarshal([]byte(runValueRefCommand(t, repo, append(args, flags...)...)), &response); err != nil {
			t.Fatal(err)
		}
		return response
	}
	for _, profile := range []string{"fast", "full"} {
		cb := impact("cb", "--profile", profile)
		if cb.Callers.Total != 0 || cb.References == nil || cb.References.Total != 1 ||
			len(cb.References.Entries) != 1 || cb.References.Entries[0].Endpoint.Name != "outer" {
			t.Fatalf("%s local callback impact = %+v", profile, cb)
		}
	}
	r := impact("fn")
	if r.Callers.Total != 1 || r.Callers.Entries[0].Endpoint.Name != "direct" {
		t.Fatalf("callers = %+v", r.Callers)
	}
	if r.References == nil || r.References.Total != 3 || len(r.References.Entries) != 3 {
		t.Fatalf("references = %+v", r.References)
	}
	for i, name := range []string{"pass", "store", "fallback"} {
		ref := r.References.Entries[i]
		if ref.Endpoint.Name != name || ref.Relation != "X-ENTIRE:REFERENCES" || ref.Direction != "in" {
			t.Fatalf("reference %d = %+v", i, ref)
		}
	}
	if refs := impact("fn", "--limit", "1").References; refs == nil || refs.Total != 3 || len(refs.Entries) != 1 {
		t.Fatalf("limited references = %+v", refs)
	}
	for _, depth := range []string{"2", "all"} {
		r := impact("onlyValue", "--depth", depth)
		if r.Degenerate || r.Callers.Total != 0 || r.References == nil || r.References.Total != 1 {
			t.Fatalf("value-only impact at depth %s = %+v", depth, r)
		}
		out := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "onlyValue", "--depth", depth, "--format", "text")
		if !strings.Contains(out, "References (1)") || !strings.Contains(out, "table (use.js:") {
			t.Fatalf("value-only text at depth %s = %s", depth, out)
		}
	}
}

func TestImpactScriptFunctionValues(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("script value references require the Rust companion")
	}
	for _, tc := range []struct{ path, open, close string }{
		{"use.ts", "", ""},
		{"Panel.vue", "<script setup lang='ts'>", "</script>"},
		{"Panel.svelte", "<script lang='ts'>", "</script>"},
		{"Panel.astro", "---", "---"},
	} {
		t.Run(tc.path, func(t *testing.T) {
			repo := t.TempDir()
			write(t, repo, "lib.ts", "export function transform(x: number) { return x }")
			write(t, repo, tc.path, tc.open+`
import { transform as fn } from './lib'
function pass(xs: number[]) { return xs.map(fn) }
function direct() { return fn(1) }
function shadow(fn: () => void) { register(fn) }
function local(n: number) { return n }
function store() { return { handler: local } }
`+tc.close)
			for _, profile := range []string{"fast", "full"} {
				checkFunctionImpact(t, repo, profile, "transform", "direct", "pass")
				checkFunctionImpact(t, repo, profile, "local", "", "store")
			}
		})
	}
}

func TestImpactSvelteScriptFunctionValues(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Svelte script references require the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "lib.ts", "export function common() {}\nexport function outer() {}")
	write(t, repo, "other.ts", "export function inner() {}")
	write(t, repo, "Panel.svelte", `<script context="module">
import { common, outer as work } from "./lib"
export function helper() {}
export function moduleUse() { register(work) }
</script>
<script>
import { inner as work } from "./other"
function instanceUse() { register(work, common, helper) }
function hidden(common, helper) { register(common, helper) }
</script>`)
	for _, profile := range []string{"fast", "full"} {
		checkFunctionImpact(t, repo, profile, "outer", "", "moduleUse")
		for _, name := range []string{"common", "inner", "helper"} {
			checkFunctionImpact(t, repo, profile, name, "", "instanceUse")
		}
	}
}

func TestImpactPythonFunctionValues(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("Python value references require the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "lib.py", "def transform(x): return x\n")
	write(t, repo, "use.py", `from lib import transform as fn
def pass_items(xs): return map(fn, xs)
def direct(x): return fn(x)
def shadow(fn): return map(fn, [])
def local(x): return x
def store(): return {"key": local}
`)
	checkFunctionImpact(t, repo, "full", "transform", "direct", "pass_items")
	checkFunctionImpact(t, repo, "full", "local", "", "store")
}

func TestImpactGoFunctionValues(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "use.go", "package p\nfunc target() {}\nvar stored = target\nfunc direct() { target() }\n")
	out := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "target", "--format", "text", "--profile", "full")
	if !strings.Contains(out, "References (1)") || !strings.Contains(out, "use.go") || !strings.Contains(out, "Callers (1)") {
		t.Fatalf("Go file initializer and direct call: %s", out)
	}
}

func checkFunctionImpact(t *testing.T, repo, profile, name, caller, ref string) {
	t.Helper()
	out := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", name, "--format", "json", "--profile", profile)
	var r impactResponse
	if err := json.Unmarshal([]byte(out), &r); err != nil {
		t.Fatal(err)
	}
	if (caller == "" && r.Callers.Total != 0) ||
		(caller != "" && (r.Callers.Total != 1 || len(r.Callers.Entries) != 1 || r.Callers.Entries[0].Endpoint.Name != caller)) ||
		r.References == nil || r.References.Total != 1 || len(r.References.Entries) != 1 || r.References.Entries[0].Endpoint.Name != ref {
		t.Errorf("%s %s callers = %+v, references = %+v", profile, name, r.Callers, r.References)
	}
}

func TestImpactJavaScriptImportedValues(t *testing.T) {
	if !sem.RustEngineEnabled() {
		t.Skip("JavaScript value references require the Rust companion")
	}
	repo := t.TempDir()
	write(t, repo, "lib.js", `function callback() {}
function unused() {}
module.exports = { callback, unused };
exports.extra = unused;
module.exports.other = unused;
`)
	write(t, repo, "typed.ts", "export function transform(x: number) { return x; }")
	write(t, repo, "use.js", `const {callback: fn} = require("./lib");
import {transform} from "./typed.ts";
function use() { register(fn); }
function map(xs) { xs.map(transform); }
function shadow(fn) { register(fn); }
`)
	for _, profile := range []string{"fast", "full"} {
		for name, from := range map[string]string{"callback": "use", "transform": "map", "unused": ""} {
			out := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", name, "--format", "json", "--profile", profile)
			var r impactResponse
			if err := json.Unmarshal([]byte(out), &r); err != nil {
				t.Fatal(err)
			}
			if r.Callers.Total != 0 {
				t.Errorf("%s %s callers = %+v", profile, name, r.Callers)
			}
			if from == "" {
				if !r.Degenerate || r.References != nil {
					t.Errorf("%s export-only impact = %s", profile, out)
				}
			} else if r.References == nil || r.References.Total != 1 || len(r.References.Entries) != 1 || r.References.Entries[0].Endpoint.Name != from {
				t.Errorf("%s %s references = %+v", profile, name, r.References)
			}
		}
	}
}

// An ambiguous name lists definitions and no callers, so the warning about
// value uses belongs to the lookup of one of them. Two symbols in one call
// are two answers, each with its own.
func TestValueReferenceProfileWarningForSeveralFunctions(t *testing.T) {
	t.Parallel()
	t.Run("Java", func(t *testing.T) {
		repo := t.TempDir()
		write(t, repo, "A.java", "class A {\n void work() {}\n void use() { work(); }\n}\n")
		write(t, repo, "B.java", "class B {\n void work() {}\n}\n")
		checkAmbiguousValueUses(t, repo, "A.java", "B.java", valueReferenceProfileCode, valueReferenceProfileText)
	})
	t.Run("Python", func(t *testing.T) {
		repo := t.TempDir()
		write(t, repo, "a.py", "def use(): work()\ndef work(): pass\n")
		write(t, repo, "b.py", "def work(): pass\n")
		checkAmbiguousValueUses(t, repo, "a.py", "b.py", pythonValueReferenceProfileCode, pythonValueReferenceProfileText)
	})
}

func checkAmbiguousValueUses(t *testing.T, repo, first, second, code, note string) {
	t.Helper()
	for _, verb := range []string{"neighbors", "impact"} {
		var ambiguous struct {
			DisambiguationRequired bool `json:"disambiguation_required"`
			Matches                []struct {
				Incoming []neighborEdge `json:"incoming"`
			} `json:"matches"`
		}
		var stdout, stderr bytes.Buffer
		run := func(args ...string) string {
			t.Helper()
			stdout.Reset()
			args = append([]string{verb, "--repo", repo, "--profile", "fast"}, args...)
			err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &stdout, Stderr: &stderr}, args)
			if err != nil && !strings.Contains(err.Error(), "definitions") {
				t.Fatalf("%v: %v", args, err)
			}
			return stdout.String()
		}
		if err := json.Unmarshal([]byte(run("--symbol", "work", "--format", "json")), &ambiguous); err != nil {
			t.Fatal(err)
		}
		if !ambiguous.DisambiguationRequired {
			t.Errorf("%s: two functions of one name need a choice", verb)
		}
		for _, match := range ambiguous.Matches {
			if len(match.Incoming) != 0 {
				t.Errorf("%s: an ambiguous answer lists callers without the warning", verb)
			}
		}
		if text := run("--symbol", "work", "--format", "text"); strings.Contains(text, "Callers") || strings.Contains(text, "0 production callers") {
			t.Errorf("%s: an ambiguous answer speaks of callers:\n%s", verb, text)
		}
		for _, file := range []string{first, second} {
			if text := run("--symbol", "work", "--file", file, "--format", "text"); strings.Count(text, note) != 1 {
				t.Errorf("%s: %s: want one note:\n%s", verb, file, text)
			}
		}
		if text := run("--symbol", "use", "--symbol", first+":2", "--format", "json"); strings.Count(text, code) != 2 {
			t.Errorf("%s: want one warning for each of two symbols:\n%s", verb, text)
		}
	}
}

// TestLookupsPointAtValueReferences covers functions with no caller that are
// used as values: the default answers name the uses instead of leaving
// "Callers: none" to be read as "unused".
func TestLookupsPointAtValueReferences(t *testing.T) {
	t.Parallel()
	if !sem.RustEngineEnabled() {
		t.Skip("the Go engine records no script or Java value references")
	}
	repo := t.TempDir()
	write(t, repo, "App.tsx", `function handle() { return 1; }
export function One() { return <button onClick={handle} />; }
export function Two() { return <button onClick={handle} />; }
export function Three() { return <button onClick={handle} />; }
export function Four() { return <button onClick={handle} />; }
function idle() { return 2; }
function called() { return 3; }
export function run() { return called(); }
function again() { schedule(again); }
`)
	const tool = "class Tool {\n static void fallback() {}\n Runnable pick() { return Tool::fallback; }\n"
	write(t, repo, "Tool.java", tool+"}\n")
	lookup := func(symbol string, args ...string) neighborResponse {
		t.Helper()
		var response neighborResponse
		args = append([]string{"neighbors", "--repo", repo, "--symbol", symbol, "--format", "json"}, args...)
		if err := json.Unmarshal([]byte(runValueRefCommand(t, repo, args...)), &response); err != nil {
			t.Fatal(err)
		}
		if len(response.Matches) != 1 {
			t.Fatalf("want one %s, got %#v", symbol, response.Matches)
		}
		return response
	}

	match := lookup("handle", "--limit", "2").Matches[0]
	if len(match.Incoming) != 0 || len(match.ValueReferences) != 2 || match.ValueReferencesTotal != 4 {
		t.Fatalf("want no callers and 2 of 4 uses, got %#v", match)
	}
	for name, args := range map[string][]string{
		"direction out":      {"--direction", "out"},
		"relation requested": {"--relation", "CALLS," + valueReferenceRelation},
		"other relation":     {"--relation", "USES_TYPE"},
	} {
		if match := lookup("handle", args...).Matches[0]; match.ValueReferencesTotal != 0 {
			t.Errorf("%s: value references counted beside the answer: %#v", name, match)
		}
	}
	for _, symbol := range []string{"idle", "called", "again"} {
		if match := lookup(symbol).Matches[0]; match.ValueReferencesTotal != 0 || match.ValueReferences != nil {
			t.Errorf("%s is not used as a value elsewhere: %#v", symbol, match)
		}
	}

	const summary = "Used as a value (4): "
	for _, format := range []string{"text", "agent"} {
		output := runValueRefCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "handle", "--format", format)
		if !strings.Contains(output, summary) || !strings.Contains(output, ", +1 more; list with --relation "+valueReferenceRelation) {
			t.Errorf("%s output does not point at the uses:\n%s", format, output)
		}
		if output := runValueRefCommand(t, repo, "neighbors", "--repo", repo, "--symbol", "idle", "--format", format); strings.Contains(output, "Used as a value") {
			t.Errorf("%s output invents a use:\n%s", format, output)
		}
	}
	// A tight budget keeps the count.
	response := lookup("handle")
	var compact bytes.Buffer
	if err := writeAgentNeighborsBounded(&compact, response, 120); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(compact.String(), "!value-references: 4\n") {
		t.Errorf("compact output dropped the count:\n%s", compact.String())
	}

	impact := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", "handle")
	if strings.Contains(impact, impactDegenerateMarker) || !strings.Contains(impact, "References (4)") {
		t.Errorf("impact does not list the uses:\n%s", impact)
	}
	t.Run("Java", func(t *testing.T) {
		checkValueUseProfile(t, repo, "fallback", valueReferenceProfileCode, "Java method references are not read in this profile; rerun with --profile full", func() {
			write(t, repo, "Tool.java", tool+" void direct() { fallback(); }\n}\n")
		})
	})
	t.Run("Python", func(t *testing.T) {
		const py = "def backup(): pass\ndef select(callback): return callback or backup\n"
		write(t, repo, "tool.py", py)
		response := lookup("backup", "--profile", "fast")
		if hasWarningCode(snapshotWarnings(response.Warnings), pythonValueReferenceProfileCode) {
			t.Error("lookup warning counted as a snapshot diagnostic")
		}
		if got := string(compactAgentNeighbors(response, 140)); !strings.Contains(got, "!value-references-unread; use --profile full") {
			t.Errorf("compact answer lost the profile warning:\n%s", got)
		}
		checkValueUseProfile(t, repo, "backup", "W_VALUE_REFERENCES_NOT_READ", "This profile omits value uses. To include them, rerun with --profile full", func() {
			write(t, repo, "tool.py", py+"def direct(): backup()\n")
		})
	})
}

func checkValueUseProfile(t *testing.T, repo, symbol, code, unread string, addCaller func()) {
	t.Helper()
	impact := runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", symbol, "--profile", "full")
	if strings.Contains(impact, impactDegenerateMarker) || !strings.Contains(impact, "References (1)") {
		t.Errorf("impact does not list the use:\n%s", impact)
	}
	// The fast profile omits value uses and must say so.
	impact = runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", symbol, "--profile", "fast")
	if !strings.Contains(impact, impactDegenerateMarker) || !strings.Contains(impact, "rerun with --profile full") {
		t.Errorf("fast impact hides the profile's gap:\n%s", impact)
	}
	impact = runValueRefCommand(t, repo, "impact", "--repo", repo, "--symbol", symbol, "--profile", "fast", "--depth", "all")
	if !strings.Contains(impact, impactDegenerateMarker) || strings.Count(impact, unread) != 1 {
		t.Errorf("fast impact at any depth hides the profile's gap:\n%s", impact)
	}
	// With a caller the answer is not degenerate, and the gap remains.
	addCaller()
	for name, want := range map[string]struct {
		args []string
		note bool
	}{
		"neighbors text":    {[]string{"neighbors", "--format", "text", "--profile", "fast"}, true},
		"neighbors agent":   {[]string{"neighbors", "--format", "agent", "--profile", "fast"}, true},
		"neighbors budget":  {[]string{"neighbors", "--format", "agent", "--profile", "fast", "--max-context-bytes", "2000"}, true},
		"neighbors values":  {[]string{"neighbors", "--format", "agent", "--profile", "fast", "--relation", valueReferenceRelation}, true},
		"neighbors callees": {[]string{"neighbors", "--format", "agent", "--profile", "fast", "--direction", "out"}, false},
		"neighbors types":   {[]string{"neighbors", "--format", "agent", "--profile", "fast", "--relation", "USES_TYPE"}, false},
		"neighbors full":    {[]string{"neighbors", "--format", "agent", "--profile", "full"}, false},
		"impact":            {[]string{"impact", "--profile", "fast"}, true},
		"impact any depth":  {[]string{"impact", "--profile", "fast", "--depth", "all"}, true},
		"impact full":       {[]string{"impact", "--profile", "full"}, false},
		"impact script":     {[]string{"impact", "--profile", "fast", "--symbol", "called"}, false},
	} {
		args := append(want.args[:len(want.args):len(want.args)], "--repo", repo)
		if !slices.Contains(args, "--symbol") {
			args = append(args, "--symbol", symbol)
		}
		output := runValueRefCommand(t, repo, args...)
		if got := strings.Count(output, unread); got > 1 || (got == 1) != want.note {
			t.Errorf("%s: %d notes on the profile, want %v:\n%s", name, got, want.note, output)
		}
		// JSON carries the same as a coded warning, once and only then.
		if at := slices.Index(args, "--format"); at >= 0 {
			args = slices.Delete(args, at, at+2)
		}
		if at := slices.Index(args, "--max-context-bytes"); at >= 0 {
			args = slices.Delete(args, at, at+2)
		}
		args = append(args, "--format", "json")
		var response struct {
			Warnings []sem.ProviderWarning `json:"warnings"`
		}
		if err := json.Unmarshal([]byte(runValueRefCommand(t, repo, args...)), &response); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		codes := 0
		for _, warning := range response.Warnings {
			if warning.Code == code {
				codes++
				if warning.EffectScope != sem.EffectScopeSnapshot || warning.Detail != "rerun with --profile full" {
					t.Errorf("%s: %#v", name, warning)
				}
			}
		}
		if codes > 1 || (codes == 1) != want.note {
			t.Errorf("%s: %d JSON warnings on the profile, want %v", name, codes, want.note)
		}
		if strings.Contains(output, code) {
			t.Errorf("%s: the note is printed a second time by its code:\n%s", name, output)
		}
		if strings.Contains(output, impactDegenerateMarker) {
			t.Errorf("%s: a called function has no degenerate answer:\n%s", name, output)
		}
	}
}
