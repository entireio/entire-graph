package sem

import (
	"slices"
	"testing"
)

func TestVueStoreBindings(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/vue-stores", repo)
	write(t, repo, "Deferred.vue", `<script setup lang="ts">
import { useAccount } from './stores'
function status() { return account.ready }
const later = () => account.label
function clearLater() { const alias = account; alias.reset() }
function readLater() { return signed }
function shorthandLater() { return { signed } }
function hidden(account) { return account.ready }
function early() {
  const before = account.ready
  const account = useAccount()
  return before
}
const premature = account.ready
const invoked = (() => account.ready)()
const aliasTooEarly = account
function stillEarly() { return aliasTooEarly.ready }
const account = useAccount()
const { ready: signed } = account
const { ready } = useAccount()
function shorthand() { return { ready } }
function explicitValue() { return { ready: ready } }
function shadowedValue(ready) { return { ready } }
function keyOnly() { return { ready: false } }
</script>
`)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
		})
	}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	symbols := map[string]SymbolRecord{}
	for _, f := range snap.Files {
		symbols[f.ID] = SymbolRecord{ID: f.ID, FilePath: f.Path, Name: f.Path}
	}
	for _, s := range snap.Symbols {
		symbols[s.ID] = s
		if s.FilePath == "hooks.ts" && (s.Name == "onChange" || s.Name == "selected" || s.vue != nil && s.vue.members != nil) {
			t.Errorf("unexpected Vue declaration in React hook module: %s", s.QualifiedName)
		}
	}

	// Both factories in stores.ts implement reset. Check the owner as well
	// as the member name, and keep evidence in the consumer's spelling.
	want := map[string]string{
		// The exhaustive edge check also excludes reads in early, hidden,
		// stillEarly, the immediate setup initializer and the invoked arrow.
		"Deferred CALLS useAccount":           "useAccount",
		"early CALLS useAccount":              "useAccount",
		"status ACCESSES useAccount.ready":    "account.ready",
		"later ACCESSES useAccount.label":     "account.label",
		"clearLater CALLS useAccount.reset":   "alias.reset",
		"readLater ACCESSES useAccount.ready": "signed",
		// A shorthand reads the binding, unlike an explicit key or a pattern.
		"shorthand ACCESSES useAccount.ready":      "ready",
		"explicitValue ACCESSES useAccount.ready":  "ready",
		"shorthandLater ACCESSES useAccount.ready": "signed",
		// Writes to nested bindings leave the returned members intact.
		// Direct, conditional, destructuring and captured writes invalidate them.
		"changed CALLS useChanged.guarded":  "drag.guarded",
		"changed CALLS useChanged.nested":   "drag.nested",
		"changed CALLS useChanged.iterated": "drag.iterated",
		"changed CALLS useChanged":          "useChanged",
		"changed CALLS useChanged.stable":   "drag.stable",
		// Only explicit properties that survive later overrides may resolve.
		"overrides CALLS useSpread":              "useSpread",
		"overrides CALLS useSpread.finalAction":  "spread.finish",
		"overrides CALLS useDynamic":             "useDynamic",
		"overrides CALLS useDynamic.retained":    "retained",
		"conditional CALLS useChoice":            "useChoice",
		"conditional CALLS useVariant":           "useVariant",
		"ordinaryImport CALLS useAccount":        "useAccount",
		"consumer.ts CALLS useAccount":           "useAccount",
		"returned CALLS useDrag.cancel":          "drag.cancel",
		"returned CALLS useDrag.finish":          "stop",
		"run CALLS useAccount":                   "useAccount",
		"run CALLS useAccount.reset":             "account.reset",
		"direct CALLS useAccount.reset":          "account.reset",
		"direct ACCESSES useAccount.ready":       "account.ready",
		"direct ACCESSES useAccount.label":       "account.label",
		"destructured CALLS useAccount.reset":    "clearAccount",
		"destructured CALLS useQueue.reset":      "clearQueue",
		"destructured ACCESSES useAccount.ready": "signedIn",
		"destructured ACCESSES useQueue.ready":   "queueReady.value",
		"destructured CALLS useDrag.startDrag":   "grab",
		"local CALLS useQueue.reset":             "account.reset",
		"guard ACCESSES useAccount.ready":        "session.ready",
		"guard CALLS useAccount.reset":           "session.reset",
		"guard CALLS useAccount":                 "useAccount",
		"lookup CALLS agentName":                 "agents/agentName",
	}
	localCalls := map[string]int{}
	var hookMembers []string
	for _, r := range snap.Relations {
		if r.Type != "CALLS" && r.Type != "ACCESSES" {
			continue
		}
		from, to := symbols[r.FromID], symbols[r.ToID]
		if from.Name == "blocked" {
			t.Errorf("shadowing parameter fell through to another target: %+v", r)
		}
		if from.Name == "sibling" {
			if to.FilePath != "consumer.ts" || symbols[to.ContainerID].Name != "outer" {
				t.Errorf("sibling resolved outside its lexical scope: %+v", r)
			}
			localCalls[to.Name]++
		}
		if from.Name == "conditional" && (to.Name == "ordinary" || to.Name == "alternative" || to.Name == "primary" || to.Name == "secondary") {
			t.Errorf("ambiguous factory return resolved to %s", to.Name)
		}
		// The JavaScript rules follow the hook to the function it returns.
		if from.Name == "renderWidget" && to.FilePath == "hooks.ts" && to.Name != "useWidget" {
			hookMembers = append(hookMembers, r.Type+" "+to.Name+": "+r.Reason)
		}
		if from.Name == "shadows" || from.Name == "lookalike" {
			if to.FilePath == "stores.ts" || to.FilePath == "drag.js" {
				t.Errorf("unexpected shadowed or unrelated target: %+v", r)
			}
		}
		if to.FilePath != "stores.ts" && to.FilePath != "drag.js" && to.FilePath != "agents.js" {
			continue
		}
		if to.Name == "useDrag" || to.Name == "useQueue" || to.Name == "useAccount" && from.Name == "Demo" {
			continue
		}
		target := to.Name
		if owner := symbols[to.ContainerID]; owner.ID != "" {
			target = owner.Name + "." + target
		}
		key := from.Name + " " + r.Type + " " + target
		detail, ok := want[key]
		if !ok {
			t.Errorf("unexpected or repeated edge %s", key)
			continue
		}
		delete(want, key)
		if len(r.Evidence) != 1 || r.Evidence[0].Detail != detail || r.Evidence[0].FilePath != from.FilePath || r.Evidence[0].StartLine != from.StartLine || r.Evidence[0].EndLine != from.EndLine {
			t.Errorf("%s evidence %+v, want %q in caller", key, r.Evidence, detail)
		}
	}
	if localCalls["useAccount"] != 1 || localCalls["makeQueue"] != 1 {
		t.Errorf("shadowed sibling calls: %v", localCalls)
	}
	if !hasRelationBySymbolName(snap, "CALLS", "run", "update") {
		t.Error("namespace call lost in file with store imports")
	}
	wantMembers := []string{"CALLS open: receiver type evaluated from the syntax tree"}
	if !slices.Equal(hookMembers, wantMembers) {
		t.Errorf("non-Vue hook members %q, want %q", hookMembers, wantMembers)
	}
	for missing := range want {
		t.Errorf("missing %s", missing)
	}
}

func TestVueStoreFactoryScope(t *testing.T) {
	repo := t.TempDir()
	write(t, repo, "cart.ts", `import { defineStore } from 'pinia'
export const useCart = defineStore('cart', {})
export const useAccount = defineStore('account', {})
`)
	write(t, repo, "barrel.ts", `import { defineStore } from 'pinia'
export const useCart = defineStore('other', {})
export { useCart as useMain } from './cart'
`)
	write(t, repo, "Panel.vue", `<script setup lang="ts">
import { useMain } from './barrel'
import { useAccount } from './cart'
useMain()
function outer() { function useAccount() {} useAccount() }
function blocked(useAccount) { useAccount() }
</script>
`)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
			assertSnapshotWorkerOrder(t, repo, opts)
			if profile == ProfileSyntaxOnly {
				return
			}
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
			if err != nil {
				t.Fatal(err)
			}
			symbols := map[string]SymbolRecord{}
			for _, s := range snap.Symbols {
				symbols[s.ID] = s
			}
			var main, local bool
			for _, r := range snap.Relations {
				from, to := symbols[r.FromID], symbols[r.ToID]
				if r.Type != "CALLS" || from.FilePath != "Panel.vue" {
					continue
				}
				switch from.Name {
				case "Panel":
					if to.Name == "useCart" {
						if to.FilePath != "cart.ts" {
							t.Errorf("wrong store %s", to.ID)
						}
						main = true
					}
				case "blocked":
					if to.Name == "useAccount" {
						t.Errorf("parameter bound to %s", to.ID)
					}
				case "outer":
					if to.Name == "useAccount" && to.FilePath == "Panel.vue" {
						local = true
					}
				}
			}
			if !main || !local {
				t.Errorf("factory through barrel=%v, local binding=%v", main, local)
			}
		})
	}
}
