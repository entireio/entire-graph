package sem

import (
	"strings"
	"testing"
)

const vueTaskCardSample = `<template>
  <!-- An archived <template> with <script>commentedOut()</script> -->
  <article id="card-root" :task-id="task.id">
    <template v-if="task.done"><span>done</span></template>
    <button @click="toggleDone">toggle</button>
  </article>
</template>

<script lang="ts">
export interface TaskCardProps { title: string }
</script>

<script setup lang="ts">
import { formatDue } from '@/utils/format'

function toggleDone(): void {
  function inner(): string {
    return formatDue()
  }
  inner()
}
</script>

<style scoped>
.card > span { color: red; }
</style>
`

// The view must keep every byte offset and line of the component: script
// bodies verbatim, everything else blank, newlines in place.
func TestVueScriptViewKeepsOffsetsAndOnlyScriptBodies(t *testing.T) {
	view, ok := vueScriptViewOf(vueTaskCardSample)
	if !ok {
		t.Fatal("expected a script view")
	}
	if view.dialect != "ts" {
		t.Fatalf("dialect = %q, want ts", view.dialect)
	}
	if len(view.content) != len(vueTaskCardSample) {
		t.Fatalf("view length %d, source length %d", len(view.content), len(vueTaskCardSample))
	}
	for i := range vueTaskCardSample {
		if (vueTaskCardSample[i] == '\n') != (view.content[i] == '\n') {
			t.Fatalf("newline moved at byte %d", i)
		}
	}
	for _, kept := range []string{"export interface TaskCardProps", "function toggleDone(): void {", "import { formatDue } from '@/utils/format'"} {
		at := strings.Index(vueTaskCardSample, kept)
		if view.content[at:at+len(kept)] != kept {
			t.Errorf("script text %q was not kept in place", kept)
		}
	}
	for _, blanked := range []string{"commentedOut", "card-root", "toggle</button>", "color: red", "<script", "</script>", "<template"} {
		if strings.Contains(view.content, blanked) {
			t.Errorf("non-script text %q survived in the view", blanked)
		}
	}
}

func TestVueScriptViewDialects(t *testing.T) {
	for _, testCase := range []struct {
		name, source, dialect string
		ok                    bool
	}{
		{"default js", "<script>\nexport default {}\n</script>\n", "js", true},
		{"ts", "<script lang=\"ts\">\nconst a = 1\n</script>\n", "ts", true},
		{"tsx", "<script setup lang='tsx'>\nconst a = 1\n</script>\n", "tsx", true},
		{"jsx", "<script lang=\"jsx\">\nconst a = 1\n</script>\n", "jsx", true},
		{"ts with plain js block", "<script>\nexport default { name: 'A' }\n</script>\n<script setup lang=\"ts\">\nconst a = 1\n</script>\n", "ts", true},
		{"jsx with ts block", "<script lang=\"jsx\">\nconst a = 1\n</script>\n<script setup lang=\"ts\">\nconst b = 2\n</script>\n", "tsx", true},
		{"unsupported lang", "<script lang=\"coffee\">\na = 1\n</script>\n", "", false},
		{"template only", "<template>\n  <div id=\"x\"></div>\n</template>\n", "", false},
		{"blank script", "<template><div/></template>\n<script setup>\n\n</script>\n", "", false},
		{"external script only", "<template><div/></template>\n<script src=\"./TicketTimer.js\"></script>\n", "", false},
		{"script inside template is not top level", "<template>\n  <div><script>evil()</script></div>\n</template>\n", "", false},
	} {
		t.Run(testCase.name, func(t *testing.T) {
			view, ok := vueScriptViewOf(testCase.source)
			if ok != testCase.ok || view.dialect != testCase.dialect {
				t.Fatalf("got (%q, %v), want (%q, %v)", view.dialect, ok, testCase.dialect, testCase.ok)
			}
		})
	}
}

// Script declarations become symbols nested under the component, while the
// file-level component, document and element symbols keep their IDs and
// containers.
func TestVueComponentParsesScriptDeclarations(t *testing.T) {
	_, language, status := fixtureParser{}.ParseWithStatus("src/components/TaskCard.vue", vueTaskCardSample)
	if language != "Vue" {
		t.Fatalf("language = %q, want Vue", language)
	}
	if status.ParseError {
		t.Fatalf("unexpected parse status: %+v", status)
	}
	symbols := fixtureCoreSymbols(t, "local/app", "src/components/TaskCard.vue", vueTaskCardSample)
	byID := map[string]SymbolRecord{}
	for _, symbol := range symbols {
		byID[symbol.ID] = symbol
	}
	const prefix = "local/app:Vue:src/components/TaskCard.vue:"
	component, document := prefix+"component:TaskCard", prefix+"document:TaskCard"
	want := map[string]string{ // symbol ID -> container ID
		component:                          "",
		document:                           "",
		prefix + "element:card-root":       document,
		prefix + "interface:TaskCardProps": component,
		prefix + "function:toggleDone":     component,
	}
	for id, container := range want {
		symbol, ok := byID[id]
		if !ok {
			t.Errorf("missing symbol %s; have %s", id, symbolIDs(symbols))
			continue
		}
		if symbol.ContainerID != container {
			t.Errorf("%s container = %q, want %q", id, symbol.ContainerID, container)
		}
	}
	if symbol := byID[prefix+"function:toggleDone"]; symbol.StartLine != 16 {
		t.Errorf("toggleDone starts on line %d, want 16", symbol.StartLine)
	}
	for _, symbol := range symbols {
		if symbol.Name == "inner" && symbol.ContainerID != prefix+"function:toggleDone" {
			t.Errorf("nested inner container = %q, want toggleDone", symbol.ContainerID)
		}
		if symbol.Name == "task" || symbol.Name == "id" {
			t.Errorf("phantom symbol from a template binding: %s", symbol.ID)
		}
	}
}

// Without a parseable script the component keeps exactly the inventory
// extraction it always had.
func TestVueComponentWithoutScriptKeepsFileEntities(t *testing.T) {
	for _, source := range []string{
		"<template>\n  <div id=\"only\"></div>\n</template>\n",
		"<template>\n  <div id=\"only\"></div>\n</template>\n<script lang=\"coffee\">\nx = 1\n</script>\n",
	} {
		entities, language, status := fixtureParser{}.ParseWithStatus("Only.vue", source)
		if language != "Vue" || status.ParseError != strings.Contains(source, "coffee") {
			t.Fatalf("language %q status %+v", language, status)
		}
		got := map[string]bool{}
		for _, entity := range entities {
			got[entity.Kind+":"+entity.Name] = true
		}
		if len(entities) != 3 || !got["component:Only"] || !got["document:Only"] || !got["element:only"] {
			t.Fatalf("entities = %+v", entities)
		}
	}
}

// A script syntax error is reported against the component's own line numbers.
func TestVueScriptParseErrorUsesFileLines(t *testing.T) {
	source := "<template>\n  <div></div>\n</template>\n\n<script setup lang=\"ts\">\nconst ok = 1\nfunction broken( {\n</script>\n"
	_, language, status := fixtureParser{}.ParseWithStatus("Broken.vue", source)
	if language != "Vue" || !status.ParseError || status.Code != "E_PARSE_ERROR" {
		t.Fatalf("language %q status %+v", language, status)
	}
	if !strings.Contains(status.Detail, "line 7") && !strings.Contains(status.Detail, "line 8") {
		t.Fatalf("detail %q does not point at the script's file line", status.Detail)
	}
}

func TestVueAliasSuffixTarget(t *testing.T) {
	known := map[string]bool{
		"src/mixins/paging.js":                true,
		"src/components/base/BaseList.vue":    true,
		"src/util/format.ts":                  true,
		"packages/admin/src/util/format.ts":   true,
		"src/components/forms/index.js":       true,
		"src/components/forms/FieldGroup.vue": true,
		"src/core/index.ts":                   true,
	}
	repo := t.TempDir()
	for path := range known {
		body := "export default function item() {}\n"
		if strings.HasSuffix(path, ".vue") {
			body = "<script>\nexport default {}\n</script>\n"
		}
		writeFile(t, repo, path, body)
	}
	for _, testCase := range []struct{ spec, want string }{
		{"@/mixins/paging", "src/mixins/paging.js"},
		{"~/components/base/BaseList.vue", "src/components/base/BaseList.vue"},
		{"@/components/forms", "src/components/forms/index.js"},
		{"@/util/format", ""},   // two files end in util/format.ts
		{"./mixins/paging", ""}, // not an alias
		{"@/missing/thing", ""},
		{"@vueuse/core", ""}, // a scoped package, not an alias, though src/core/index.ts exists
		{"~@/mixins/paging", "src/mixins/paging.js"},
	} {
		writeFile(t, repo, "App.vue", "<script>\nimport item from '"+testCase.spec+"'\nexport default { extends: item }\n</script>\n")
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test")
		if err != nil {
			t.Fatal(err)
		}
		var targets []string
		for _, edge := range relationsOfType(snapshot.Relations, "EXTENDS") {
			for _, sym := range snapshot.Symbols {
				if sym.ID == edge.ToID {
					targets = append(targets, sym.FilePath)
				}
			}
		}
		if strings.Join(targets, ",") != testCase.want {
			t.Errorf("%s extends %v, want %q", testCase.spec, targets, testCase.want)
		}
	}
}

// Characters whose lowercase form has a different byte length must not move
// script boundaries: the block scan indexes a lowercase copy with offsets into
// the source.
func TestVueScriptViewWithLengthChangingCharacters(t *testing.T) {
	for _, prefix := range []string{"İstanbul İzmir ", "KKK ", "\xff\xfe broken "} {
		source := "<template>\n  <p>" + strings.Repeat(prefix, 40) + "</p>\n</template>\n\n<script setup lang=\"ts\">\nfunction keep(): number {\n  return 1\n}\n</script>\n<style>\n.x { color: red; }\n</style>\n"
		view, ok := vueScriptViewOf(source)
		if !ok || len(view.content) != len(source) {
			t.Fatalf("prefix %q: ok=%v, view length %d, source length %d", prefix, ok, len(view.content), len(source))
		}
		body := "\nfunction keep(): number {\n  return 1\n}\n"
		at := strings.Index(source, body)
		if view.content[at:at+len(body)] != body || strings.Contains(view.content, "script") {
			t.Fatalf("prefix %q: script body not kept exactly:\n%q", prefix, view.content)
		}
	}
	// An unterminated template full of shrinking characters must not slice past
	// the end of the lowercase copy.
	if _, ok := vueScriptViewOf("<template>\n" + strings.Repeat("İK", 200)); ok {
		t.Fatal("a component with no script must report no view")
	}
}

func TestJSLocalImportCandidatesReachExtensionlessComponents(t *testing.T) {
	candidates := jsLocalImportCandidates("src/views/Customers.vue", "../components/BaseList")
	found := false
	for _, candidate := range candidates {
		if candidate == "src/components/BaseList.vue" {
			found = true
		}
		if candidate == "src/components/BaseList.ts" && found {
			t.Fatal(".vue must be tried after the script extensions")
		}
	}
	if !found {
		t.Fatalf("candidates = %v", candidates)
	}
}

func TestVuexCallsResolveRootAndSameLineMembers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "App.vue", "<template><div/></template>")
	writeFile(t, repo, "store.js", `import Vuex from 'vuex'
import module from './module'
export default new Vuex.Store({
	actions: { load() {} }, mutations: { save() {} },
	modules: { module }
})
`)
	writeFile(t, repo, "module.js", `export default {
	namespaced: true,
	mutations: { save() {} },
	actions: { load() {},
		refresh({dispatch, commit}) {
			dispatch('load', nested(1, 2), { root: true })
			commit('save', null, { root: true })
		},
		local({dispatch, commit}) {
			dispatch('load', { root: true })
			commit('save', null, { root: false })
		}
	}
}`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	for _, target := range []string{"load", "save"} {
		for _, caller := range []string{"refresh", "local"} {
			for _, path := range []string{"store.js", "module.js"} {
				want := (caller == "refresh") == (path == "store.js")
				got := hasRelationBySymbolNameAndFile(snapshot, "CALLS", caller, "module.js", target, path)
				if got != want {
					t.Errorf("%s -> %s in %s = %v, want %v", caller, target, path, got, want)
				}
			}
		}
	}
}

func TestVueUnsupportedScriptPreservesInventoryAndReportsGap(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Only.vue", "<template><div id='real'/></template><script lang='coffee'>x = 1</script>")
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	failures := snapshot.Header.PartialFailures
	if len(failures) != 1 || failures[0].Code != "E_UNSUPPORTED_LANGUAGE" || failures[0].FilePath != "Only.vue" || len(snapshot.Symbols) != 3 {
		t.Fatalf("unsupported script: failures=%+v symbols=%v", failures, symbolIDs(snapshot.Symbols))
	}
}

func TestVueScriptIsNotMarkup(t *testing.T) {
	source := `<template><span id="real"/></template><script setup>
const id = 'fake'
const example = ' id="example"'
</script>`
	entities, _, _ := fixtureParser{}.ParseWithStatus("App.vue", source)
	for _, e := range entities {
		if e.Kind == "element" && e.Name != "real" {
			t.Errorf("element from script: %s", e.Name)
		}
	}
}

func TestVuexNestedFunctionIsNotAnAction(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "App.vue", "<template><div/></template>")
	writeFile(t, repo, "store.js", `import Vuex from 'vuex'
export default new Vuex.Store({
    actions: {
        load() { function helper() {} },
        run({ dispatch }) {
            dispatch('load')
            dispatch('helper')
        }
    }
})`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test")
	if err != nil {
		t.Fatal(err)
	}
	for _, target := range []string{"load", "helper"} {
		if got := hasRelationBySymbolNameAndFile(snapshot, "CALLS", "run", "store.js", target, "store.js"); got != (target == "load") {
			t.Errorf("dispatch %s resolved=%v", target, got)
		}
	}
}

func TestVueSetupEventsBelongToComponent(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "App.vue", `<template><div @click="emit('template')" /></template>
<script setup>
const emit = defineEmits(['ready'])
emit('ready')
bus.on('change', refresh)
function refresh() { emit('nested') }
</script>`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	var component SymbolRecord
	for _, sym := range snapshot.Symbols {
		if sym.Kind == "component" {
			component = sym
		}
	}
	if component.ID == "" {
		t.Fatal("missing component")
	}
	got := map[string]bool{}
	for _, r := range snapshot.Relations {
		if r.FromID == component.ID && (r.Type == "EMITS" || r.Type == "LISTENS_ON") {
			got[r.Type+" "+r.Evidence[0].Detail] = true
		}
	}
	if len(got) != 3 || !got["EMITS template"] || !got["EMITS ready"] || !got["LISTENS_ON change"] {
		t.Fatalf("setup events %v", got)
	}
}

func TestVueTemplateLiteralsDoNotHideScript(t *testing.T) {
	for _, body := range []string{
		`<div v-if="text === '<template>'"></div>`,
		`<div title="</template>"><template #footer>slot</template></div>`,
		`{{ text === '<template>' ? '</other>' : '' }}`,
		`{{ '</template>' }}`,
		`<span>{{ unfinished</span>`,
		`<textarea><!-- <template></textarea>`,
		`<title></template></title>`,
		`<script>const s = "</template>"</script>`,
		`<style>/* <template> */</style>`,
		strings.Repeat("{{", 1000),
	} {
		source := "<template>" + body + "</template><script setup>run()</script>"
		view, ok := vueScriptViewOf(source)
		if !ok || strings.TrimSpace(view.content) != "run()" || VueTemplateBody(source) != body {
			t.Errorf("wrong block boundaries for %s", body)
		}
	}
}

func TestVuexInlineModuleNamespace(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "App.vue", `<script>
function wrong() { store.dispatch('load') }
function right() { store.dispatch('cart/load') }
function shared() { store.dispatch('clear') }
</script>`)
	writeFile(t, repo, "store.js", `import {createStore} from 'vuex'
export default createStore({
  modules: {
    cart: {
      actions: { load({commit}) { commit('save') } },
      namespaced: true,
      mutations: { save() {} },
    },
    common: { actions: { clear() {} } }
  }
})`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		file, from, to string
		want           bool
	}{
		{"App.vue", "wrong", "load", false},
		{"App.vue", "right", "load", true},
		{"App.vue", "shared", "clear", true},
		{"store.js", "load", "save", true},
	} {
		if got := hasRelationBySymbolNameAndFile(snapshot, "CALLS", tc.from, tc.file, tc.to, "store.js"); got != tc.want {
			t.Errorf("%s -> %s = %v", tc.from, tc.to, got)
		}
	}
}

func TestVueImportsNeverComeFromRawContent(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Unit.vue", `<template><span>import fake from './fake'</span></template>
<script setup>
import real from './real'
</script>`)
	for _, profile := range []Profile{ProfileFast, ProfileFull} {
		snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		imports := relationsOfType(snapshot.Relations, "IMPORTS")
		if len(imports) != 1 || !strings.Contains(imports[0].ToID, "real") {
			t.Errorf("%s script imports: %+v", profile, imports)
		}
	}
}
