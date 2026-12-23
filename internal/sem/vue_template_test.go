package sem

import (
	"os"
	"slices"
	"testing"
)

func TestVueNumericReferenceBounds(t *testing.T) {
	for ref, want := range map[string]string{
		"&#x10ffff;":    "\U0010ffff",
		"&#1114112;":    "&#1114112;",
		"&#xD800;":      "&#xD800;",
		"&#x80000041;":  "&#x80000041;",
		"&#4294967361;": "&#4294967361;",
	} {
		if got := vueAttributeValue(ref); got != want {
			t.Errorf("vueAttributeValue(%q) = %q, want %q", ref, got, want)
		}
	}
}

func TestVueTemplateRelations(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/vue-template", repo)
	// Vue's native-tag lookup is case sensitive. A lowercase tag that is
	// absent from the compiler's native sets can still name a setup import.
	for _, name := range []string{"Portal", "Search", "Keygen", "Menuitem", "Button", "Mesh", "None", "BaseTransition"} {
		writeFile(t, repo, name+".vue", "<template><span/></template>")
	}
	writeFile(t, repo, "TagLookup.vue", `<template>
  <portal/><search/><keygen/><menuitem/>
  <button/><mesh/><none/><base-transition/>
  <Mesh/>
</template>
<script setup>
import Portal from './Portal.vue'
import Search from './Search.vue'
import Keygen from './Keygen.vue'
import Menuitem from './Menuitem.vue'
import Button from './Button.vue'
import Mesh from './Mesh.vue'
import None from './None.vue'
import BaseTransition from './BaseTransition.vue'
</script>`)
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
			t.Run(string(profile), func(t *testing.T) {
				assertRustSnapshotParity(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
			})
		}
	}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	symbols := map[string]SymbolRecord{}
	for _, s := range snap.Symbols {
		symbols[s.ID] = s
	}
	want := map[string]bool{
		"ShadowHandlers CALLS ready": true, "ShadowSetup CALLS Child": true, "ShadowOptions CALLS Registered": true,
		"NamedImports CALLS NamedSource": true, "NamedOptions CALLS NamedSource": true,
		"PrivateRefs CALLS Panel": true, "PublicRefs CALLS Panel": true, "PublicRefs CALLS Dialog": true,
		"returnedOpen CALLS openPanel": true, "publicAlias CALLS openPanel": true,
		"localOpen CALLS openPanel": true, "explicitOpen CALLS openPanel": true,
		"TwoScripts CALLS Panel": true, "TwoScripts CALLS Dialog": true, "visible CALLS openPanel": true,
		"SetupFirst CALLS setupSave": true, "SetupFirst CALLS setupOpen": true, "SetupFirst CALLS cancel": true,
		"MethodsFirst CALLS setupSave": true, "MethodsFirst CALLS setupOpen": true, "MethodsFirst CALLS cancel": true,
		"ClassUser CALLS Child": true, "ClassOptions CALLS Panel": true,
		"Owned CALLS Registered": true, "Owned CALLS Panel": true, "Owned CALLS Dialog": true,
		"SetupOwner CALLS Child": true, "SetupOwner CALLS Panel": true, "SetupOwner CALLS Dialog": true,
		"Common CALLS Child": true, "Common CALLS Registered": true,
		"Visibility CALLS title":     true,
		"Visibility CALLS aliasOnly": true, "Visibility CALLS direct": true, "Visibility CALLS wired": true,
		"Visibility CALLS asMethod": true, "Visibility CALLS inside": true, "Visibility CALLS localAlias": true,
		"TwoScripts CALLS visible": true, "External CALLS externalOpen": true,
		"Unresolved CALLS Child": true, "Unresolved CALLS notify": true, "Unresolved LISTENS_ON ready": true,
		// The two decoders preserve invalid scalars and disallowed controls,
		// retain U+0080 without C1 remapping, and decode each reference once.
		"Inline EMITS edge:&#0;:\u0080:&#x110000;:&#xD800;:&quot;": true,
		"Inline CALLS log": true, "Inline CALLS show": true, "Inline EMITS decoded": true,
		"Inline CALLS Child": true, "Inline LISTENS_ON submit": true, "Inline CALLS finish": true,
		"Inline CALLS choose": true, "Inline CALLS publish": true, "Inline CALLS send": true,
		"RefKeys CALLS Panel": true, "RefKeys CALLS Dialog": true,
		"aliased CALLS openPanel": true, "reversed CALLS openPanel": true, "literal CALLS openPanel": true,
		"External CALLS Panel": true, "External CALLS Registered": true, "externalOpen CALLS openPanel": true,
		"SetupRefs CALLS Panel": true, "SetupRefs CALLS Registered": true, "setup CALLS openPanel": true,
		"TwoScripts CALLS Unused": true, "TwoScripts CALLS hidden": true, "hidden CALLS openPanel": true, "TwoScripts CALLS Child": true,
		"RawText CALLS Child": true, "RawText CALLS update": true,
		"RawText CALLS choose": true, "RawText LISTENS_ON pick": true,
		"TagLookup CALLS Portal": true, "TagLookup CALLS Search": true, "TagLookup CALLS Keygen": true,
		"TagLookup CALLS Menuitem": true, "TagLookup CALLS Mesh": true,
		"Native CALLS Child": true, "Native CALLS handleNative": true, "Native CALLS handleCustom": true,
		"Native LISTENS_ON native": true, "Native EMITS forwarded": true,
		"Loops CALLS Child": true, "Loops LISTENS_ON pick": true, "Loops CALLS choose": true,
		"Loops CALLS reset": true, "Loops CALLS load": true, "PugSlots CALLS save": true,
		"Slots CALLS Child": true, "Slots CALLS submit": true, "Slots CALLS saveAs": true,
		"PugSlots CALLS Child": true, "PugSlots LISTENS_ON open": true, "PugSlots CALLS start": true, "PugSlots CALLS send": true,
		"Mixed CALLS Child": true, "Mixed CALLS Registered": true,
		"Mixed CALLS handle": true, "Mixed CALLS send": true,
		"Mixed LISTENS_ON save": true, "Mixed LISTENS_ON submit": true,
		"Overrides CALLS Registered": true, "Overrides CALLS Child": true,
		"Refs CALLS Child": true, "Refs CALLS Panel": true,
		"open CALLS openPanel": true, "restored CALLS openPanel": true,
		"Parent CALLS Child": true, "Parent CALLS Registered": true,
		"Parent CALLS LocalCard": true, "Parent CALLS handleSave": true,
		"Parent CALLS onChange": true, "Parent CALLS onClose": true,
		"Parent LISTENS_ON save": true, "Parent LISTENS_ON open": true,
		"Parent LISTENS_ON changed": true, "Parent LISTENS_ON closed": true,
		"Parent EMITS forwarded": true, "Parent EMITS pressed": true,
		"Child EMITS save": true, "Async CALLS Child": true, "Options CALLS Child": true,
	}
	openingLines := map[string]int{
		"ShadowHandlers CALLS ready": 6, "ShadowSetup CALLS Child": 4, "ShadowOptions CALLS Registered": 4,
		"NamedImports CALLS NamedSource": 6, "NamedOptions CALLS NamedSource": 4,
		"SetupFirst CALLS setupSave": 2, "SetupFirst CALLS setupOpen": 3, "SetupFirst CALLS cancel": 6,
		"MethodsFirst CALLS setupSave": 2, "MethodsFirst CALLS setupOpen": 3, "MethodsFirst CALLS cancel": 6,
		"ClassUser CALLS Child": 2, "ClassOptions CALLS Panel": 2,
		"Owned CALLS Registered": 3, "Owned CALLS Panel": 4, "Owned CALLS Dialog": 5,
		"SetupOwner CALLS Child": 2, "SetupOwner CALLS Panel": 3, "SetupOwner CALLS Dialog": 5,
		"Common CALLS Child": 2, "Common CALLS Registered": 3,
		"Visibility CALLS title":     14,
		"Visibility CALLS aliasOnly": 5, "Visibility CALLS direct": 6, "Visibility CALLS wired": 7,
		"Visibility CALLS asMethod": 8, "Visibility CALLS inside": 9, "Visibility CALLS localAlias": 10,
		"TwoScripts CALLS visible": 6, "External CALLS externalOpen": 5,
		"Unresolved CALLS Child": 6, "Unresolved CALLS notify": 2,
		"Inline CALLS log": 11, "Inline CALLS show": 15,
		"Inline CALLS Child": 2, "Inline CALLS finish": 3, "Inline CALLS choose": 5,
		"Inline CALLS publish": 8, "Inline CALLS send": 9,
		"External CALLS Panel": 2, "External CALLS Registered": 3,
		"SetupRefs CALLS Panel": 2, "SetupRefs CALLS Registered": 3,
		"TwoScripts CALLS hidden": 5, "TwoScripts CALLS Child": 4,
		"RawText CALLS Child": 13, "RawText CALLS update": 2, "RawText CALLS choose": 13,
		"TagLookup CALLS Portal": 2, "TagLookup CALLS Search": 2, "TagLookup CALLS Keygen": 2,
		"TagLookup CALLS Menuitem": 2, "TagLookup CALLS Mesh": 4,
		"Native CALLS Child": 2, "Native CALLS handleNative": 2, "Native CALLS handleCustom": 2,
		"Loops CALLS Child": 9, "Loops CALLS choose": 10, "Loops CALLS reset": 12,
		"Loops CALLS load": 13, "PugSlots CALLS save": 15,
		"Mixed CALLS Child": 8, "Mixed CALLS Registered": 22,
		"Overrides CALLS Registered": 2, "Overrides CALLS Child": 3,
		"Parent CALLS handleSave": 6, "Mixed CALLS handle": 8, "Mixed CALLS send": 22,
		"Slots CALLS submit": 6, "Slots CALLS saveAs": 9,
		"PugSlots CALLS Child": 9, "PugSlots CALLS start": 9, "PugSlots CALLS send": 11,
	}
	for _, r := range snap.Relations {
		from, to := symbols[r.FromID], symbols[r.ToID]
		if from.Kind != "component" && !(len(r.Evidence) > 0 && r.Evidence[0].Kind == "template_ref") {
			continue
		}
		name := to.Name
		switch r.Type {
		case "EMITS", "LISTENS_ON":
			name = r.Evidence[0].Detail
		case "CALLS", "ACCESSES":
			if to.Kind != "component" && from.Kind == "component" && !slices.Contains([]string{"Parent", "Mixed", "Slots", "PugSlots", "Loops", "Native", "RawText", "Inline", "Unresolved", "Visibility", "TwoScripts", "External", "SetupFirst", "MethodsFirst", "ShadowHandlers", "ShadowOptions", "ShadowSetup"}, from.Name) {
				continue
			}
		default:
			continue
		}
		key := from.Name + " " + r.Type + " " + name
		if !want[key] {
			t.Errorf("unexpected or duplicate %s: %+v", key, r)
			continue
		}
		delete(want, key)
		if to.Kind == "component" {
			if len(r.Evidence) == 0 {
				t.Errorf("missing tag in %s", key)
			}
			for _, e := range r.Evidence {
				if e.Kind != "render_site" || e.FilePath != from.FilePath || e.StartLine <= 0 || e.StartLine != e.EndLine {
					t.Errorf("wrong render evidence for %s: %+v", key, e)
				}
			}
		}
		if line := openingLines[key]; line > 0 {
			kind := "template_call"
			if to.Kind == "component" {
				kind = "render_site"
			}
			if len(r.Evidence) != 1 || r.Evidence[0].Kind != kind || r.Evidence[0].StartLine != line || r.Evidence[0].EndLine != line {
				t.Errorf("%s: expected %s at opening line %d, got %+v", key, kind, line, r.Evidence)
			}
		}
		switch key {
		case "TwoScripts CALLS Unused":
			if len(r.Evidence) != 2 || r.Evidence[0].Detail != "Badge" || r.Evidence[1].Detail != "Unused" {
				t.Errorf("mixed script imports: %+v", r)
			}
		case "hidden CALLS openPanel", "aliased CALLS openPanel", "literal CALLS openPanel", "reversed CALLS openPanel",
			"publicAlias CALLS openPanel", "returnedOpen CALLS openPanel", "explicitOpen CALLS openPanel",
			"localOpen CALLS openPanel", "visible CALLS openPanel":
			file := "Dialog.vue"
			if slices.Contains([]string{"hidden", "reversed", "returnedOpen", "publicAlias", "explicitOpen"}, from.Name) {
				file = "Panel.vue"
			}
			if to.FilePath != file {
				t.Errorf("%s: got %s, want %s", key, to.FilePath, file)
			}
		case "Parent CALLS Child":
			if len(r.Evidence) != 2 || r.Evidence[0].StartLine != 6 || r.Evidence[0].Detail != "ChildCard" || r.Evidence[1].StartLine != 8 || r.Evidence[1].Detail != "child-card" {
				t.Errorf("opening tags: %+v", r)
			}
		case "Parent CALLS LocalCard":
			if len(r.Evidence) != 8 || r.Evidence[0].Kind != "top_level_call_site" || r.Evidence[1].StartLine != 15 || r.Evidence[7].StartLine != 16 || r.EvidenceDropped != 2 || !slices.Contains(r.WarningCodes, "EVIDENCE_TRUNCATED") {
				t.Errorf("ordinary call + renders: %+v", r)
			}
		case "Parent CALLS Registered":
			if len(r.Evidence) != 1 || r.Evidence[0].Detail != "badge" {
				t.Errorf("ambiguous registration: %+v", r)
			}
		}
	}
	for k := range want {
		t.Errorf("missing %s", k)
	}
}

func TestVueRegistriesShareScriptReads(t *testing.T) {
	files := []FileRecord{{Path: "Badge.vue", Language: "Vue"}, {Path: "boot.js", Language: "JavaScript"}, {Path: "util.ts", Language: "TypeScript"}}
	reads := map[string]int{}
	templates := vueTemplates{files: map[string]bool{"Badge.vue": true}, records: map[string][]SymbolRecord{"Badge.vue": {{ID: "badge", Kind: "component"}}}, read: func(path string) (string, bool) {
		reads[path]++
		if path == "boot.js" {
			return "import Badge from './Badge.vue'\napp.component('Badge',Badge)", true
		}
		return "", true
	}}
	if templates.buildRegistries(t.Context(), files, nil) != nil || templates.globals["badge"].ID != "badge" {
		t.Fatalf("unexpected global registration: %v", templates.globals)
	}
	for _, file := range files {
		if reads[file.Path] != 1 {
			t.Errorf("%s read %d times", file.Path, reads[file.Path])
		}
	}
}

func TestVueRegistryRetainsAmbiguity(t *testing.T) {
	for _, ids := range [][]string{{"a", "b", "a"}, {"", "a"}, {"a", "", "a"}} {
		registry := vueRegistry{}
		for _, id := range ids {
			registry.add("child", SymbolRecord{ID: id})
		}
		if item, present := registry["child"]; !present || item.ID != "" {
			t.Errorf("after %q expected an unresolved key, got %+v", ids, registry)
		}
	}
}

func TestVueTemplateStoreVisibility(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "tasks.ts", `import { defineStore } from 'pinia'
export const useTaskStore = defineStore('tasks', { actions: { save() {} } })
`)
	const imports = "import { useTaskStore } from './tasks'\n"
	const private = "const actions = useTaskStore()\n"
	for name, body := range map[string]string{
		"Private": "<script>\n" + imports + private + `export default { data() { return { actions: {} } } }
</script>
<template><button @click="actions.save()" /></template>`,
		"Setup": "<script setup>\n" + imports + private + `</script>
<template><button @click="actions.save()" /></template>`,
		"Alias": "<script>\n" + imports + private + `export default { setup() { return { publicActions: actions } } }
</script>
<template><button @click="publicActions.save()" /><button @click="actions.save()" /></template>`,
		"Local": "<script>\n" + imports + `export default { setup() { const local = useTaskStore(); return { actions: local } } }
</script>
<template><button @click="actions.save()" /><button @click="local.save()" /></template>`,
		"Mixed": "<script>\n" + imports + private + `</script>
<script setup>
const { save: published } = useTaskStore()
</script>
<template><button @click="actions.save()" /><button @click="published" /></template>`,
		"SetupWins": "<script>\n" + imports + `const privateActions = useTaskStore()
export default { setup() { return { actions: privateActions } } }
</script>
<script setup>
const actions = { save: () => {} }
</script>
<template><button @click="actions.save()" /></template>`,
		"Shadowed": "<script>\n" + imports + private + `export default { setup(actions) { return { actions } } }
</script>
<template><button @click="actions.save()" /></template>`,
	} {
		writeFile(t, repo, name+".vue", body)
	}
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		assertRustSnapshotParity(t, repo, opts)
	}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	symbols := map[string]SymbolRecord{}
	for _, s := range snap.Symbols {
		symbols[s.ID] = s
	}
	want := map[string]bool{
		"Setup actions.save": true, "Alias publicActions.save": true, "Local actions.save": true,
		"Mixed published": true, "Mixed actions.save": true,
	}
	for _, r := range snap.Relations {
		if r.Type != "CALLS" || symbols[r.ToID].Name != "save" {
			continue
		}
		for _, e := range r.Evidence {
			if e.Kind != "template_call" {
				continue
			}
			name := symbols[r.FromID].Name
			key := name + " " + e.Detail
			if !want[key] {
				t.Errorf("%s: unexpected template store call %q", name, e.Detail)
				continue
			}
			delete(want, key)
		}
	}
	if len(want) != 0 {
		t.Errorf("missing template store calls: %v", want)
	}
}

func TestVueTemplateRegistrationSpreads(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Child.vue", "<template><span /></template>")
	writeFile(t, repo, "Other.vue", "<template><span /></template>")
	writeFile(t, repo, "Host.vue", `<template><Child/><Earlier/><Later/><Unknown/></template>
<script>
import Child from './Child.vue'
import Other from './Other.vue'
const overrides = { Earlier: Other, Later: Other }
export default { components: {
    Unknown: Child, ...dynamic,
    Child, ...{ Child: Other }, Earlier: Child, ...overrides, Later: Child
} }
</script>`)
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		assertRustSnapshotParity(t, repo, opts)
	}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	names := map[string]string{}
	for _, sym := range snap.Symbols {
		names[sym.ID] = sym.Name
	}
	want := map[string]string{"Child": "Other", "Earlier": "Other", "Later": "Child"}
	for _, rel := range snap.Relations {
		if rel.Type != "CALLS" || names[rel.FromID] != "Host" {
			continue
		}
		for _, ev := range rel.Evidence {
			if ev.Kind != "render_site" {
				continue
			}
			if got := names[rel.ToID]; want[ev.Detail] != got {
				t.Errorf("%s resolved to %s", ev.Detail, got)
			}
			delete(want, ev.Detail)
		}
	}
	if len(want) != 0 {
		t.Errorf("missing registrations: %v", want)
	}
}

func TestVueGlobalRegistrationScope(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Child.vue", "<template><span/></template>")
	writeFile(t, repo, "boot.ts", `import Child from './Child.vue'
const Required = require('./Child.vue')
function install(Child: any) {
  app.component('Badge', Child)
  app.component('Conflict', Child)
}
const init = ({ Child }) => Vue.component('Destructured', Child)
function local() {
  { const Child = other; app.component('Hidden', Child) }
  app.component('Visible', Child)
}
function hoisted() { Vue.component('Hoisted', Child); var Child = other }
app.component('Conflict', Child)
Vue.component('Plain', Child)
app.component('Common', Required)
`)
	// The registration scan must see only the position-preserving script
	// view. The template contains literal call text and multibyte characters.
	writeFile(t, repo, "Registration.vue", `<template>
  <div>例 app.component('MarkupOnly', Child)</div>
  <FromScript/>
</template>
<script lang="ts">
import Child from './Child.vue'
function installLocal(Child: unknown) { app.component('ScriptShadow', Child) }
app.component('FromScript', Child)
</script>`)
	writeFile(t, repo, "Shadowed.vue", "<template><Badge/><Conflict/><Destructured/><Hidden/><Hoisted/><ScriptShadow/><MarkupOnly/></template>")
	writeFile(t, repo, "Live.vue", "<template><Visible/><Plain/><Common/></template>")
	for _, profile := range []Profile{ProfileFast, ProfileFull} {
		opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
		if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
			assertRustSnapshotParity(t, repo, opts)
		}
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
		if err != nil {
			t.Fatal(err)
		}
		symbols := map[string]SymbolRecord{}
		for _, s := range snap.Symbols {
			symbols[s.ID] = s
		}
		want := map[string][]Evidence{
			"Live": {
				{Kind: "render_site", FilePath: "Live.vue", StartLine: 1, EndLine: 1, Detail: "Visible"},
				{Kind: "render_site", FilePath: "Live.vue", StartLine: 1, EndLine: 1, Detail: "Plain"},
				{Kind: "render_site", FilePath: "Live.vue", StartLine: 1, EndLine: 1, Detail: "Common"},
			},
			"Registration": {{Kind: "render_site", FilePath: "Registration.vue", StartLine: 3, EndLine: 3, Detail: "FromScript"}},
		}
		for _, r := range snap.Relations {
			if r.Type != "CALLS" || symbols[r.ToID].Kind != "component" {
				continue
			}
			owner := symbols[r.FromID].Name
			evidence, ok := want[owner]
			if !ok || symbols[r.ToID].Name != "Child" {
				t.Errorf("%s: unexpected component call %+v", profile, r)
				continue
			}
			delete(want, owner)
			if profile == ProfileFull && !slices.Equal(r.Evidence, evidence) {
				t.Errorf("%s render sites: got %+v, want %+v", owner, r.Evidence, evidence)
			}
		}
		for owner := range want {
			t.Errorf("%s: missing %s CALLS Child", profile, owner)
		}
	}
}

func TestVueTemplateMethodDeclarations(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Host.vue", `<template>
  <button @click="log({ save() {}, async remove() {}, get value() { return read() } })" />
  <button @click="log(class { static save() {} }); finish()" />
  <button @click="log({ save() {} }); save()" />
  <button @click="log({ reset() {} }, () => accept())" />
  <input :value="{ remove() {}, label: title() }"/>
  <button @click="handle"/>
  <button @click="log(/reset()/); new remove()"/>
</template>
<script setup lang="ts">
function log(...args: unknown[]) {}
function save() {}
function remove() {}
function value() {}
function read() {}
function finish() {}
function reset() {}
function accept() {}
function title() {}
function handle() {}
</script>`)
	for _, profile := range []Profile{ProfileFast, ProfileFull} {
		opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
		if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
			assertRustSnapshotParity(t, repo, opts)
		}
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
		if err != nil {
			t.Fatal(err)
		}
		names := map[string]string{}
		for _, s := range snap.Symbols {
			names[s.ID] = s.Name
		}
		want := map[string][]int{
			"log": {2, 3, 4, 5, 8}, "read": {2}, "finish": {3}, "save": {4},
			"accept": {5}, "title": {6}, "handle": {7},
		}
		for _, r := range snap.Relations {
			if r.Type != "CALLS" || names[r.FromID] != "Host" {
				continue
			}
			name := names[r.ToID]
			var lines []int
			for _, site := range r.Evidence {
				lines = append(lines, site.StartLine)
			}
			if expected, ok := want[name]; !ok || profile == ProfileFull && !slices.Equal(lines, expected) {
				t.Errorf("%s: call to %s at lines %v, want %v", profile, name, lines, expected)
			}
			delete(want, name)
		}
		for name := range want {
			t.Errorf("%s: missing %s", profile, name)
		}
	}
}
