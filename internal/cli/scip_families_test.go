package cli

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	scippb "github.com/scip-code/scip/bindings/go/scip"
)

// Each @ marks one occurrence of the selected target in the source. Other
// identifiers (including imports and signature types) may have independent
// references. Compare decoded symbol identities as well as byte offsets.
func TestSCIPReferenceFamilies(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const callback = "function work() {}\nfunction use() { items.map(@work); queue(@work); /* queue(work) */ }\nfunction skip(work) { queue(work) }\n"
	const api = "export function work() {}\n"
	for _, tc := range []struct {
		family, language, path, token, target, kind, source string
		files                                               map[string]string
	}{
		{"Julia direct", "Julia", "Sample.jl", "target", "target", "CALLS",
			"module Example\ntarget(x) = x\nfunction run(x)\n \"λ target(x)\"; @target(x); @target(x) # target(x)\nend\nend\n", nil},
		{"Erlang direct", "Erlang", "demo.erl", "target", "target", "CALLS",
			"-module(demo).\ntarget(X) -> X.\nrun(X) -> \"λ target(X)\", @target(X), @target(X). % target(X)\n", nil},
		{"Haskell application", "Haskell", "Demo.hs", "target", "target", "CALLS",
			"module Demo where\ntarget x = x\nrun x = (\"λ target x\", @target x, @target x, map target [x]) -- target x\n", nil},
		{"OCaml application", "OCaml", "demo.ml", "target", "target", "CALLS",
			"let target x = x\nlet run x = (\"λ target x\", @target x, @target x, List.map target [x]) (* target x *)\nlet shadow target x = target x\n", nil},
		{"Go method value", "Go", "app.go", "Execute", "Base.Execute", "X-ENTIRE:REFERENCES",
			"package sample\ntype Base struct{}\nfunc collect(x ...func()){}\nfunc (b Base) Execute() {}\nfunc run(b Base) { collect(b.@Execute, b.@Execute) }\n", nil},
		{"Go receiver", "Go", "app.go", "Run", "Left.Run", "CALLS",
			"package p\ntype Left struct{}\nfunc (Left) Run() {}\ntype Right struct{}\nfunc (Right) Run() {}\nfunc call(x Left) {\n x.@Run(); x.@Run(); /* x.Run() */\n { x := Right{}; x.Run() }\n x.@Run()\n}\n", nil},
		{"Go interface dispatch", "Go", "app.go", "Run", "Runner.Run", "CALLS",
			"package p\ntype Runner interface { Run() }\ntype Task struct{}\nfunc (Task) Run() {}\nfunc call(x Runner) { x.@Run(); x.@Run() }\n", nil},
		{"Go external import", "Go", "app.go", "Print", "external:fmt.Print", "CALLS",
			"package p\nimport log \"fmt\"\nfunc report() {\n log.@Print(1); log.@Print(2)\n { log := makeLocal(); log.Print(3) }\n log.@Print(\"log.Print()\")\n}\n", nil},
		{"Go qualified local import", "Go", "app.go", "Work", "Work", "CALLS",
			"package p\nimport alias \"example.org/p/lib\"\nfunc call() { alias.@Work(); alias.@Work() }\n", map[string]string{"go.mod": "module example.org/p\n", "lib/work.go": "package lib\nfunc Work() {}\n"}},
		{"JavaScript callback", "JavaScript", "main.js", "work", "work", "X-ENTIRE:REFERENCES", callback, nil},
		{"TypeScript callback", "TypeScript", "main.ts", "work", "work", "X-ENTIRE:REFERENCES", callback, nil},
		{"Python callback", "Python", "main.py", "work", "work", "X-ENTIRE:REFERENCES",
			"def work(x): return x\ndef run(xs): return map(@work, xs), sorted(xs, key=@work)\ndef skip(work): return map(work, [])\n", nil},
		{"TypeScript namespace import", "TypeScript", "main.ts", "work", "work", "CALLS",
			"import * as lib from './api';\nfunction run() { lib.@work(); lib.@work(); }\n", map[string]string{"api.ts": api}},
		{"TypeScript awaited alias", "TypeScript", "main.ts", "task", "work", "ASYNC_CALLS",
			"import {work as task} from './api';\nasync function run() { queue(@task); await @task(); await @task(); }\n", map[string]string{"api.ts": api}},
		{"Python import alias", "Python", "main.py", "work", "work", "CALLS",
			"import api as lib\ndef run():\n lib.@work(); lib.@work() # lib.work()\n", map[string]string{"api.py": "def work(): pass\n"}},
		{"Python attribute", "Python", "app.py", "work", "work", "CALLS",
			"class Client:\n def work(self): pass\nclass Handler:\n def __init__(self): self.client = Client()\n def run(self):\n  self.client.@work(); self.client.@work() # self.client.work()\n", nil},
		{"Python external alias", "Python", "app.py", "step", "external:vendor.next_step", "CALLS",
			"from vendor import next_step as step\ndef run():\n step_var = @step(); @step()\n", nil},
		{"Python constructor", "Python", "app.py", "Client", "Client", "CONSTRUCTS",
			"class Client: pass\ndef run():\n return @Client(), @Client() # Client()\n", nil},
		{"TypeScript constructor", "TypeScript", "main.ts", "Box", "Box", "CONSTRUCTS",
			"class Box {}\nfunction run() { new @Box(); new @Box(); /* new Box() */ }\n", nil},
		{"TypeScript interface dispatch", "TypeScript", "app.ts", "owner", "Dog.owner", "CALLS",
			"export interface Pet { owner(): string; }\nexport class Dog implements Pet { owner(): string { return 'a'; } }\nexport class Cat implements Pet { owner(): string { return 'b'; } }\nexport function callPet(p: Pet): string { return p.@owner() + p.@owner(); }\n", nil},
		{"Vue listener", "Vue", "app.vue", "handle", "handle", "CALLS",
			`<script setup>
function handle() {}
</script>
<template>
 <button @click="@handle"/>
 <button @click="@handle(); @handle()"/>
 <!-- <button @click="handle"/> -->
 <button v-pre @click="handle"/>
</template>
`, nil},
		{"Svelte template", "Svelte", "app.svelte", "Icon", "Icon", "CALLS",
			"<script>\nfunction Icon() {}\n</script>\n<@Icon/><@Icon/>\n", nil},
		{"Astro template", "Astro", "app.astro", "Icon", "Icon", "CALLS",
			"---\nfunction Icon() {}\n---\n<@Icon/><@Icon/>\n", nil},
		{"Vue template", "Vue", "app.vue", "Icon", "Icon", "CALLS",
			"<script setup>\nfunction Icon() {}\n</script>\n<template><@Icon/><@Icon/></template>\n", nil},
	} {
		t.Run(tc.family, func(t *testing.T) {
			repo := t.TempDir()
			for path, content := range tc.files {
				write(t, repo, path, content)
			}
			source, want := scipMarkedSource(tc.source, tc.token)
			if len(want) < 2 {
				t.Fatal("expected repeated sites")
			}
			write(t, repo, tc.path, source)
			index, note := exportSCIPSites(t, repo, "--worktree")
			if note.ReferenceSites == nil || note.PartialFailureCount > 0 {
				t.Fatalf("bad export: %+v", note)
			}
			c := note.ReferenceSites.ByLanguage[tc.language][tc.kind]
			if c == nil || c.Relations == 0 || c.MissingTarget > 0 || c.MissingEvidence == c.Relations {
				t.Errorf("%s coverage: %+v", tc.kind, c)
			}
			if tc.kind == "ASYNC_CALLS" && note.ReferenceSites.DuplicateSites != 2 {
				t.Errorf("awaited calls should each be projected once: %+v", note.ReferenceSites)
			}
			if external, ok := strings.CutPrefix(tc.target, "external:"); ok {
				for _, info := range index.ExternalSymbols {
					if info.DisplayName == external {
						checkSCIPSymbolSites(t, index, tc.path, info.Symbol, want)
						return
					}
				}
				t.Fatalf("missing external symbol %s", tc.target)
			}
			checkSCIPSites(t, index, tc.path, tc.target, want)
			switch tc.target {
			case "Dog.owner":
				checkSCIPSites(t, index, tc.path, "Cat.owner", want)
			case "Runner.Run":
				checkSCIPSites(t, index, tc.path, "Task.Run", want)
			}
		})
	}
}

// A measured request must retain the existing committed-file alias map in
// the provider header. There is no separate document for a symlink.
func TestSCIPCommittedImportThroughSymlink(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "api.ts", "export function work() {}\n")
	if err := os.Symlink("api.ts", filepath.Join(repo, "link.ts")); err != nil {
		t.Skipf("symlink unavailable: %v", err)
	}
	src, want := scipMarkedSource("import { work as task } from './link';\nfunction call() { @task(); @task(); }\n", "task")
	write(t, repo, "main.ts", src)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	index, _ := exportSCIPSites(t, repo)
	checkSCIPSites(t, index, "main.ts", "work", want)
	for _, doc := range index.Documents {
		if doc.RelativePath == "link.ts" {
			t.Fatal("symlink should not introduce a second document")
		}
	}
}

func TestSCIPFieldRoles(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, tc := range []struct{ path, token, source string }{
		{"app.go", "Count", `package sample
type State struct { Count int }
func (s *State) update() {
 s.@Count = 1; s.@Count++
 _ = s.@Count + s.@Count
 _ = &s.@Count
 _ = "s.Count" // s.Count
}
`},
		{"types.c", "a", `typedef struct { int a; } User;
int f(User x) {
 x.@a = 1; x.@a = 2;
 int total = x.@a + x.@a;
 int *p = &x.@a; /* x.a */
 return total + *p;
}
`},
	} {
		t.Run(tc.path, func(t *testing.T) {
			repo := t.TempDir()
			src, want := scipMarkedSource(tc.source, tc.token)
			write(t, repo, tc.path, src)
			index, _ := exportSCIPSites(t, repo, "--worktree")
			checkSCIPSites(t, index, tc.path, tc.token, want)
			roles := []scippb.SymbolRole{scippb.SymbolRole_WriteAccess, scippb.SymbolRole_WriteAccess, scippb.SymbolRole_ReadAccess, scippb.SymbolRole_ReadAccess, 0}
			for _, occ := range index.Documents[0].Occurrences {
				span, _ := occ.SourceRange()
				for i, r := range want {
					if span == r && occ.SymbolRoles != int32(roles[i]) {
						t.Errorf("%v role %d, want %v", r, occ.SymbolRoles, roles[i])
					}
				}
			}
		})
	}
}

func TestSCIPHierarchyAndSignatures(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const derived = "class Base {}\ninterface Shape {}\nclass Child extends @Base implements @Shape {\n"
	for _, tc := range []struct{ path, language, source string }{
		{"app.go", "Go", `package sample
type Base struct{}
type Wrapper struct { *@Base; Named Base }
func convert(Base int, a *@Base, b []@Base) *@Base {
 // Base
 return a
}
`},
		{"app.ts", "TypeScript", derived + "  run(a: @Base): @Base { return a }\n}\nfunction generic<Base>(Base: Base): Base { return Base }\n"},
		{"app.java", "Java", derived + "  @Base run(@Base Base) { return Base; }\n}\n"},
		{"App.cs", "C#", "class Base {}\ninterface Shape {}\nclass Child : @Base, Shape {\n  @Base Run(@Base Base) { return Base; }\n}\n"},
		{"app.php", "PHP", "<?php\n" + derived + "  function run(@Base $a): @Base { return $a; }\n}\n"},
		{"app.py", "Python", "class Base: pass\nclass Child(@Base):\n  def run(self, a: @Base) -> @Base: return a\n  # class Fake(Base): pass\n"},
		{"app.rs", "Rust", "struct Base;\ntrait Shape {}\nimpl @Shape for Base {}\nfn run(x: &@Base) -> &@Base { x }\n// impl Shape for Base {}\nfn generic<Base>(x: Base) -> Base { x }\n"},
		{"app.js", "JavaScript", "class Base {}\nclass Child extends @Base { text = 'extends Base'; }\n"},
	} {
		t.Run(tc.language, func(t *testing.T) {
			repo := t.TempDir()
			src, bases := scipMarkedSource(tc.source, "Base")
			src, interfaces := scipMarkedSource(src, "Shape")
			write(t, repo, tc.path, src)
			index, note := exportSCIPSites(t, repo, "--worktree")
			checkSCIPSites(t, index, tc.path, "Base", bases)
			if note.ReferenceSites == nil || note.PartialFailureCount != 0 {
				t.Fatalf("unexpected export: %+v", note)
			}
			var families []string
			if tc.language != "Rust" {
				families = append(families, "EXTENDS", "INHERITS")
			}
			if tc.language != "JavaScript" {
				families = append(families, "PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE")
			}
			if len(interfaces) > 0 {
				checkSCIPSites(t, index, tc.path, "Shape", interfaces)
				families = append(families, "IMPLEMENTS")
			}
			for _, family := range families {
				c := note.ReferenceSites.ByLanguage[tc.language][family]
				if c == nil || c.Relations == 0 || c.MissingEvidence == c.Relations {
					t.Errorf("expected measured %s, got %+v", family, c)
				}
			}
		})
	}
}

func TestSCIPNestedBindings(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const component = "<script>\nfunction work() {}\nfunction run(){ @work(); [1,2].map(work => work()); @work() }\n</script>\n"
	for _, tc := range []struct{ path, source string }{
		{"app.svelte", component},
		{"app.vue", component},
		{"app.rs", "fn work() {}\nfn once() { @work(); if let Some(work) = get() { work() }; @work() }\nfn many() { @work(); while let Some(work) = get() { work() }; @work() }\n"},
	} {
		t.Run(tc.path, func(t *testing.T) {
			repo := t.TempDir()
			src, want := scipMarkedSource(tc.source, "work")
			write(t, repo, tc.path, src)
			index, _ := exportSCIPSites(t, repo, "--worktree")
			checkSCIPSites(t, index, tc.path, "work", want)
		})
	}
	t.Run("ambiguous receiver", func(t *testing.T) {
		repo := t.TempDir()
		src, want := scipMarkedSource("class A { work(){} }\nclass B { work(){} }\nfunction run(a: A){ a.@work(); {const a = new B(); a.@work()}; a.@work() }\n", "work")
		write(t, repo, "app.ts", src)
		index, note := exportSCIPSites(t, repo, "--worktree")
		// The scopes tell that the call in the block is on the inner `a`, a B,
		// and the calls around it on the parameter, so each has its position
		// under its own target and none is rejected.
		checkSCIPSites(t, index, "app.ts", "A.work", []scippb.Range{want[0], want[2]})
		checkSCIPSites(t, index, "app.ts", "B.work", want[1:2])
		if note.ReferenceSites == nil || note.ReferenceSites.OmittedSites != 0 {
			t.Errorf("expected no rejected bindings, got %+v", note.ReferenceSites)
		}
	})
}
