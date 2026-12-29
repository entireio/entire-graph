package sem

import (
	"os"
	"path/filepath"
	"testing"
)

func TestJSBareCallCollisions(t *testing.T) {
	const src = `function ordinary() {} namespace ordinary {}
 function run() {} namespace run {}
 function print() {}
 ordinary(value); new Other(); schedule(value, run); new run(); print(value)`
	symbols := []SymbolRecord{
		{Name: "ordinary", Kind: "function", Language: "TypeScript"},
		{Name: "run", Kind: "function", Language: "TypeScript"},
		{Name: "print", Kind: "function", Language: "TypeScript"},
	}
	for _, path := range []string{"calls.ts", "Calls.vue"} {
		ctx := t.Context()
		plain, err := newJSScanState(ctx, path, src)
		if err != nil {
			t.Fatal(err)
		}
		if plain.bareCalls != nil || plain.mergedBindings != nil {
			t.Fatalf("%s: ordinary scan retained bare calls or merged bindings", path)
		}
		collisions := newJSCallCollisions(symbols, map[string][]string{"run": {"./lib"}})
		scan, err := scanJSWithBindings(ctx, path, src, nil, nil, collisions)
		if err != nil {
			t.Fatal(err)
		}
		if got := scan.bareCalls; len(got) != 3 || got[0].name != "run" || got[1].name != "run" || got[2].name != "print" {
			t.Fatalf("%s: expected only colliding arguments, constructors and calls, got %+v", path, got)
		}
		if got := scan.mergedBindings; len(got) != 1 || got[0].Name != "run" {
			t.Fatalf("%s: expected only colliding merged binding, got %+v", path, got)
		}
	}
}

func TestVueScriptOwnership(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/vue-script", repo)
	writeFile(t, repo, "Construct.js", `import { remote as Run } from './lib'
{
  function Run() {}
  new Run()
}
Run()
export function shadow(Run) { new Run() }`)
	writeFile(t, repo, "Callback.js", `import { remote as run } from './lib'
{
  function run() {}
  queueMicrotask(run)
}
run()
export function shadowCallback(run) { queueMicrotask(run) }`)
	writeFile(t, repo, "ReverseCallback.js", `import { remote as run } from './lib'
export function reverseCallback() {
  { function run() {} run() }
  queueMicrotask(run)
}`)
	writeFile(t, repo, "Forward.js", `import { remote as run } from './lib'
export function work(value) { { function run() {} run(value) } run() }`)
	writeFile(t, repo, "Reverse.js", `import { remote as run } from './lib'
export function reverse(value) { { function run() {} run() } return run(value) }`)
	writeFile(t, repo, "Both.js", `import { remote as run } from './lib'
export function both(value) { { function run() {} run(value) } run(value) }`)
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	build := func() map[string]SymbolRecord {
		snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
		if err != nil {
			t.Fatal(err)
		}
		symbols := map[string]SymbolRecord{}
		labels := map[string]string{}
		for _, f := range snapshot.Files {
			labels[f.ID] = f.Path
		}
		for _, s := range snapshot.Symbols {
			if s.Kind == "document" {
				continue
			}
			label := s.FilePath + "#" + s.Name
			if _, ok := symbols[label]; ok {
				t.Fatalf("duplicate declaration %s", label)
			}
			labels[s.ID] = label
			symbols[label] = s
		}
		edges := map[string]int{}
		for _, r := range snapshot.Relations {
			edges[labels[r.FromID]+" "+r.Type+" "+labels[r.ToID]]++
		}
		for _, want := range []string{
			"First.vue#First CONTAINS shared.js#onHover",
			"Second.vue#Second CONTAINS shared.js#onHover",
			"First.vue#First CONTAINS shared.js#caption",
			"Second.vue#Second CONTAINS shared.js#format",
			"First.vue#First INHERITS clock.js#clock",
			"Second.vue#Second INHERITS clock.js#clock",
			"shared.js#caption CALLS shared.js#format",
			"shared.js#caption CALLS clock.js#minutes",
			"Options.vue#key CALLS Options.vue#reload",
			"Options.vue#sort CALLS Options.vue#reload",
			"Options.vue#count ACCESSES Options.vue#visible",
			"Setup.vue#Setup CALLS store.ts#useAccount",
			"Setup.vue#Setup PARAM_TYPE store.ts#Credentials",
			"Setup.vue#onKeydown CALLS Setup.vue#close",
			"Shadow.vue#render CALLS Shadow.vue#copy",
			"Shadow.vue#render CALLS Shadow.vue#print",
			"Plain.vue.js#run CALLS Plain.vue.js#close",
			"local.js#direct CALLS local.js#close",
			"Forward.js#work DATA_FLOWS Forward.js#run",
			"Reverse.js#reverse DATA_FLOWS lib.js#remote",
			"lib.js#remote DATA_FLOWS Reverse.js#reverse",
			"Both.js#both DATA_FLOWS Both.js#run",
			"Both.js#both DATA_FLOWS lib.js#remote",
			"Construct.js CALLS Construct.js#Run",
			"Construct.js CALLS lib.js#remote",
			"Callback.js X-ENTIRE:REFERENCES Callback.js#run",
			"Callback.js CALLS lib.js#remote",
			"ReverseCallback.js#reverseCallback CALLS ReverseCallback.js#run",
			"ReverseCallback.js#reverseCallback X-ENTIRE:REFERENCES lib.js#remote",
			"Block.js#inside CALLS Block.js#run",
			"Block.js#outside CALLS lib.js#remote",
			"Block.js CALLS Block.js#run",
			"Block.js CALLS lib.js#remote",
			"Namespace.ts#localCaller CALLS Namespace.ts#load",
			"Namespace.ts#importedCaller CALLS lib.js#remote",
			"Scope.vue#Scope CALLS store.ts#useAccount",
			"Scope.vue#Scope PARAM_TYPE Scope.vue#PrivateState",
			"Shadow.vue#Shadow CALLS Shadow.vue#getAccount",
			"Mixed.vue#Mixed CALLS Mixed.vue#getAccount",
			"Mixed.vue#Mixed CALLS store.ts#useAccount",
		} {
			if edges[want] != 1 {
				t.Errorf("expected one %s, got %d", want, edges[want])
			}
		}
		for _, bad := range []string{
			"Construct.js#shadow CALLS lib.js#remote",
			"Construct.js#shadow CALLS Construct.js#Run",
			"Callback.js CALLS Callback.js#run",
			"ReverseCallback.js#reverseCallback CALLS lib.js#remote",
			"Callback.js#shadowCallback X-ENTIRE:REFERENCES lib.js#remote",
			"Callback.js#shadowCallback X-ENTIRE:REFERENCES Callback.js#run",
			"Callback.js#shadowCallback CALLS lib.js#remote",
			"Callback.js#shadowCallback CALLS Callback.js#run",
			"First.vue#First CONTAINS shared.js#unrelated",
			"Second.vue#Second CONTAINS shared.js#unrelated",
			"First.vue#First CALLS shared.js#onHover",
			"Options.vue#literal ACCESSES Options.vue#visible",
			"Setup.vue#Setup CALLS store.ts#unrelated",
			"Shadow.vue#Shadow CALLS store.ts#useAccount",
			"Forward.js#work DATA_FLOWS lib.js#remote",
			"Reverse.js#reverse DATA_FLOWS Reverse.js#run",
			"Reverse.js#run DATA_FLOWS Reverse.js#reverse",
			"Block.js#outside CALLS Block.js#run",
			"Block.js#inside CALLS lib.js#remote",
			"Namespace.ts#localCaller CALLS lib.js#remote",
			"Namespace.ts#importedCaller CALLS Namespace.ts#load",
			"Scope.vue#Scope CALLS Scope.vue#account",
			"Scope.vue#helper CALLS Scope.vue#account",

			"Setup.vue#unrelatedCall CALLS Setup.vue#close",
			"local.js#invoke CALLS local.js#close",
			"local.js#nested CALLS local.js#close",
		} {
			if edges[bad] > 0 {
				t.Errorf("unexpected %s", bad)
			}
		}
		for _, bad := range []string{"Options.vue#other", "Setup.vue#fake", "Setup.vue#hidden", "First.vue#onHover", "Second.vue#onHover"} {
			if _, ok := symbols[bad]; ok {
				t.Errorf("unexpected declaration %s", bad)
			}
		}
		return symbols
	}
	before := build()
	for _, tc := range []struct {
		label, owner, source string
		start, end           int
	}{
		{"shared.js#onHover", "", "onHover() {}", 14, 14},
		{"Options.vue#key", "Options.vue#Options", "key: {\n      handler: 'reload',\n      immediate: true\n    }", 4, 7},
		{"Setup.vue#open", "Setup.vue#Setup", "open = defineModel<boolean>(\n  'open', { default: false }\n)", 8, 10},
	} {
		s := before[tc.label]
		content, err := os.ReadFile(filepath.Join(repo, s.FilePath))
		if err != nil {
			t.Fatal(err)
		}
		source, ok := exactSymbolSource(string(content), s)
		if !ok || source != tc.source || s.StartLine != tc.start || s.EndLine != tc.end || s.ContainerID != before[tc.owner].ID {
			t.Errorf("incorrect source or ownership for %s: %q %+v", tc.label, source, s)
		}
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
		})
	}
	// Line shifts in both the SFC and the shared module must preserve IDs.
	for _, file := range []string{"First.vue", "Setup.vue", "Options.vue", "shared.js"} {
		path := filepath.Join(repo, file)
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, append([]byte("\n"), data...), 0600); err != nil {
			t.Fatal(err)
		}
	}
	after := build()
	for label, s := range before {
		if after[label].ID != s.ID {
			t.Errorf("ID changed for %s: %q -> %q", label, s.ID, after[label].ID)
		}
	}
}

// A caller can reach two bindings of the same name, but only one of
// those calls may be awaited. A method key introduces no lexical binding.
func TestVueScriptScopedAliases(t *testing.T) {
	repo := t.TempDir()
	files := map[string]string{
		"alias.ts": `import { remote as storeData } from './lib'
export function shadowAlias(storeData: () => void) { storeData() }
export function useAlias() { storeData() }`,
		"named.js": `import { remote } from './lib'
export function shadowNamed(remote) { remote() }
export function useNamed() { remote() }`,
		"merged.ts": `import { remote as run } from './lib'
namespace N {
  export function run() {}
  export namespace run { export function more() {} }
  export function work() { run(); run.more() }
}
function outside() { run() }`,
		"classes.js": `import { remote as Task } from './lib'
{
  function Task() {}
  function local() { Task() }
}
{
  class Task {}
  function work() { new Task() }
}
function remoteTask() { Task() }
function shadow(Task) { new Task() }`,
		"lib.js":      "export function remote() {}",
		"local.js":    "import { remote as run } from './lib'; export async function work() { { function run() {} await run(); } run(); }",
		"imported.js": "import { remote as run } from './lib'; export async function work() { { function run() {} run(); } await run(); }",
		"method.js":   "import { remote as run } from './lib'; { function run() {} } export default { run() { run() } }",
	}
	for path, src := range files {
		if err := os.WriteFile(filepath.Join(repo, path), []byte(src), 0600); err != nil {
			t.Fatal(err)
		}
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			labels := map[string]string{}
			for _, s := range snapshot.Symbols {
				labels[s.ID] = s.FilePath + "#" + s.Kind + "." + s.Name
			}
			edges := map[string]int{}
			for _, r := range snapshot.Relations {
				if r.Type == "CALLS" || r.Type == "ASYNC_CALLS" || r.Type == "CONSTRUCTS" {
					edges[labels[r.FromID]+" "+r.Type+" "+labels[r.ToID]]++
				}
			}
			if profile != ProfileSyntaxOnly {
				want := []string{
					"alias.ts#function.useAlias CALLS lib.js#function.remote",
					"named.js#function.useNamed CALLS lib.js#function.remote",
					"method.js#method.run CALLS lib.js#function.remote",
					"merged.ts#function.work CALLS merged.ts#function.run",
					"merged.ts#function.work CALLS merged.ts#function.more",
					"merged.ts#function.outside CALLS lib.js#function.remote",
					"classes.js#function.local CALLS classes.js#function.Task",
					"classes.js#function.work CONSTRUCTS classes.js#class.Task",
					"classes.js#function.remoteTask CALLS lib.js#function.remote",
				}
				for _, path := range []string{"local.js", "imported.js"} {
					want = append(want, path+"#function.work CALLS "+path+"#function.run", path+"#function.work CALLS lib.js#function.remote")
				}
				if profile == ProfileFull {
					want = append(want, "local.js#function.work ASYNC_CALLS local.js#function.run", "imported.js#function.work ASYNC_CALLS lib.js#function.remote")
				}
				for _, key := range want {
					if edges[key] != 1 {
						t.Errorf("expected exactly one %s, got %d", key, edges[key])
					}
					delete(edges, key)
				}
				if len(edges) != 0 {
					t.Errorf("unexpected scoped calls: %v", edges)
				}
			}
			assertSnapshotWorkerOrder(t, repo, opts)
		})
	}
}
