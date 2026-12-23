# Vue Corpus

Two realistic Vue applications with a hand-written ground truth. Each app has an
`expected.json` that lists the symbols and relations a correct graph contains,
and tags every fact with the gap it measures. `vue_corpus_test.go` builds a
snapshot of each app, scores it against `expected.json`, and ratchets the
result in `score.json`, so every Vue improvement shows up as facts gained per
tag and every regression fails the test.

```sh
go test ./internal/sem -run 'TestVueCorpus' -v            # score and compare
go test ./internal/sem -run 'TestVueCorpusScore' -update  # record a new score
VUE_CORPUS_VERBOSE=1 go test ./internal/sem -run 'TestVueCorpusScore' -v  # list every missing fact
```

| App | Dialect |
|---|---|
| `taskboard/` | Vue 3, TypeScript, `<script setup lang="ts">`, Pinia, vue-router, composables, `@/` path alias |
| `helpdesk/` | Options API, JavaScript, Vuex modules, mixins, event bus, global registration, kebab-case tags |

The apps are never built or run. They contain no `node_modules` or lockfiles,
and every relative and aliased import resolves to a file in the app.

## Manifest Format

```json
{
  "app": "taskboard",
  "symbols": [
    {"file": "src/components/TaskCard.vue", "name": "toggleDone", "kind": "function", "line": 31, "tag": "script-symbols"}
  ],
  "absent_symbols": [
    {"file": "src/App.vue", "name": "selectedId", "kind": "element", "tag": "false-elements", "why": ":task-id=\"selectedId\" is a prop binding, not an HTML id"}
  ],
  "relations": [
    {"type": "IMPORTS", "from": {"file": "src/App.vue"}, "to": {"file": "src/stores/tasks.ts"}, "tag": "script-imports"},
    {"type": "CALLS", "from": {"file": "src/components/TaskCard.vue", "name": "toggleDone"}, "to": {"file": "src/stores/tasks.ts", "name": "toggleTask"}, "tag": "store-members"},
    {"type": ["CALLS", "ACCESSES"], "from": {"file": "src/views/BoardView.vue", "name": "BoardView", "kind": "component"}, "to": {"file": "src/components/TaskCard.vue", "name": "TaskCard", "kind": "component"}, "tag": "template-edges"}
  ],
  "absent_relations": [
    {"type": "HANDLES_ROUTE", "from": {"file": "src/api/agents.js", "name": "fetchAgents"}, "tag": "false-relations", "why": "get('/agents') is a client call, not a route handler"}
  ]
}
```

- `symbols[].line` is the line that declares the name. A symbol matches when a
  snapshot symbol in that file has the same name, the same kind if `kind` is
  given, and a range that contains `line`.
- `absent_symbols` lists symbols a correct graph must not emit. The name must
  appear in the file, so the trap is real. HTML-id traps set `"kind": "element"`,
  because many trap values (`inputId`, `selectedId`) are also real script
  symbols that a correct graph does emit.
- `absent_relations` lists edges a correct graph must not emit. Without `to`,
  it forbids every edge of that type from the `from` endpoint.
- A relation endpoint is a file (`file` only), a symbol (`file` and `name`,
  optionally `kind`), or an external package (`external`, such as `"pinia"`).
  `type` is one relation type or a list of acceptable types.
- Every named endpoint also appears in `symbols`, so the manifest checks itself.
- An `emit('x')` call is attributed to the function that contains it. An emit
  written inline in the template (`@click="$emit('x')"`) is attributed to the
  component.
- Each fact carries the single most specific tag: the capability a correct
  provider needs before it can emit that fact.

## Tags

Each tag maps to a gap in the Vue gap analysis (G1 to G8) or to a construct the
analysis did not cover yet.

| Tag | Gap | What it measures |
|---|---|---|
| `baseline` | | Facts covered by the original provider, including plain `.ts`/`.js` code, `.vue` component symbols, static HTML ids. The test fails if any is missing. |
| `script-symbols` | G2 | Functions, consts, and classes declared in `<script>` or `<script setup>` |
| `script-imports` | G3 | IMPORTS from a `.vue` file to `.ts`, `.js`, or `.vue` files |
| `script-calls` | G3 | CALLS from a script function to an imported function |
| `component-owner` | G4 | CONTAINS from the component to its script symbols, and top-level setup calls attributed to the component |
| `false-elements` | G5 | HTML-id false positives that must not appear |
| `template-edges` | G6 | Template event handlers to script functions, and component tags to the component they render |
| `options-api` | G7 | `methods`, `computed`, `watch`, and lifecycle hooks as symbols |
| `store-members` | G8 | Calls through store instances, destructured members, Pinia actions, and Vuex `dispatch`/`commit` strings |
| `path-alias` | new | `@/` imports resolved through the `tsconfig.json` or bundler alias |
| `lazy-imports` | new | `() => import('./X.vue')` routes and `defineAsyncComponent` |
| `global-registration` | new | `app.component` / `Vue.component` registrations used as tags elsewhere |
| `ts-types` | new | Types from `.ts` files used in `.vue` files (`defineProps<Props>()`, typed refs, typed params) |
| `mixins` | new | Components that use a mixin, and calls to mixin members through `this` |
| `event-bus` | new | EMITS and LISTENS_ON for event-bus channels and component custom events (`emit('x')` with `@x=` in the parent) |
| `tests` | new | TESTS from spec files to the composables, stores, and components they cover |
| `script-src` | new | `<script src="./x.js">` external script blocks |
| `js-resolution` | | Plain JavaScript and TypeScript resolution gaps that Vue apps hit: multi-line and aliased imports, a call to an imported function with the caller's own name, and calls between sibling functions nested in a composable or setup store |
| `false-relations` | | False positives from the original provider (see `absent_relations`) |

## Script ownership

A component owns its top-level `defineModel` bindings, setup calls to imported
`defineStore` factories, and type arguments such as `reactive<Credentials>`.
String-valued watchers in inline options link to their handlers. Reads of
computed properties on `this` produce `ACCESSES` edges.

With `<script src>`, the script file defines the methods of its default
export. Each component links to those declarations with `CONTAINS`. Two
components can share the same declaration ID and source range. The shared
fixture in `../vue-script` checks that ownership, mixin resolution and stable
IDs after line shifts. The `ReportChart.vue` template's use of `onHover` is
a separate fact from ownership of the declaration in `ReportChart.js`.

## Store and composable bindings

The script resolver follows imported Pinia factories and exported `use…`
composables through `const` bindings and destructuring, including renamed
imports and returned properties. Composables require an inline Vue script or
an import from `vue` or `pinia`. Vuex arrow getters require a `vuex` import or
a module exported with `namespaced: true`. The resolver records `CALLS` for invocations and
`ACCESSES` for reads. The evidence uses the local spelling. In Taskboard,
`signOut` calls `auth.logout()` and `onDragStart` calls the destructured
`startDrag`. In Helpdesk, the Vuex getters `agentName` and `ticketById`
are arrow functions.

The shared fixture in `../vue-stores` checks two factories that expose
`reset` and `ready` in the same module, a computed getter read through
`storeToRefs`, a renamed composable member and a namespaced Vuex getter.
A nearer lexical binding shadows the outer one. Dynamic keys and helpers
absent from the returned object stay unresolved. Template uses are scored
separately from script uses even when both refer to the same member.

## Vitest and Jest coverage

The full profile emits one `TESTS` edge per spec file and exercised symbol.
The scanner first looks for `test_call` evidence in a registered `it` or
`test` callback, including nested calls such as `expect(() => check())`.
The callback can be inline or a local function passed by name. In
`../vue-specs/named.spec.ts`, `it('checks drafts', checksDraft)` points to
the `verifyRow()` call inside `checksDraft`. Parameterized `it.each` and
`test.each` use the same rules. In `../vue-specs/parameterized.spec.ts`,
both rows share the call to `parameterDraft(row)` inside `checkDraft`, so
the spec supplies one edge for that symbol.

Throw assertions such as `expect(rejectDraft).toThrow()` and
`assert.throws(rejectDraft)` invoke their function argument. The recorded
line points to the argument, including when a local alias names the subject.
Inspecting a reference with `expect(rejectDraft).toBeDefined()` supplies no
evidence of execution. See `../vue-specs/assertions.spec.ts`.

Vitest `fails` and Jest `failing` execute the callback and count toward
coverage. The `vitest-fails.spec.ts` and `jest-failing.spec.js` fixtures
combine these modifiers with ordinary tests, focused tests and parameter
tables. A `skip` or `todo` modifier still disables the callback.

For symbols without direct evidence, the scanner follows calls to local
helpers, including helpers that call one another. In
`../vue-specs/helpers.spec.ts`, calling `makeDraft()` exercises `useDraft()`.
The recorded line is the call to `useDraft()` in the helper. A nearer binding
shadows an outer helper with the same name.

The scanner follows registrations from module scope through nested suites,
direct calls to local helpers and immediately invoked function expressions
(IIFEs). The `../vue-specs/iterators.spec.js` fixture also covers `for...of`
loops and synchronous iterator callbacks such as `forEach` and `map`.
Inside an active test, these invocations can exercise symbols as shown
in `../vue-specs/immediate.spec.ts`. An empty array or an iterator’s
`thisArg` supplies no callback evidence.
Registrations inside uncalled helpers, timer callbacks or other test bodies
do not count. Tests inside `describe.skip`, `suite.skip` or `xdescribe`
contribute no coverage, even with `test.only`.

Import aliases retain their local spelling. The index follows direct `mount` and
`shallowMount` calls from `@vue/test-utils`, local helpers that return those
calls, and `wrapper.vm` methods on the resulting component or single mixin.
It also follows imported functions, store and composable calls, and direct
Vuex action, mutation and getter calls.

A setup helper can call its callback without mounting a component.
In `../vue-specs/lifecycle.spec.js`, the call to `useDraft()` inside
`withSetup` counts as coverage. Registering `onMounted`, `onUnmounted` or
`onScopeDispose` there supplies no evidence that the hook ran. The scanner
does not infer lifecycle events from a helper’s name, so it can miss a
hook that a helper actually triggers internally.

The shared `../vue-specs` fixture checks shadowing, unused imports, uncalled
helpers, ambiguous re-exports and duplicate names. Search and store context
can suggest a spec at the recorded call line, even if the test has no named
function. Existing `CALLS` edges keep their original
owners. For example, excluding tests from the callers of `useDragDrop`
removes its colocated spec and keeps `BoardColumn`.

## Template calls and events

A resolved component tag emits `CALLS` from the enclosing component. Full
snapshots attach `render_site` evidence with the tag spelling and opening
line. The first eight evidence items survive, starting with any ordinary
call. The shared fixture in `../vue-template` checks nested slots, aliases,
async imports, repeated tags, native elements and conflicting registrations.

The component also owns calls to template handlers, including handlers
defined by an external script, and inline `EMITS`. Listening for a custom
event on a child emits `LISTENS_ON` from the parent. The Pug example
in Helpdesk uses a multiline attribute list. Taskboard's BoardView invokes
methods through a static template ref and TaskForm's `defineExpose` list.

## Baseline before Vue script support

These observations describe the original baseline. The current provider parses
Vue scripts, filters bound and data attributes from HTML IDs, and recognizes
Vue events and Vuex calls. JavaScript, TypeScript and Vue scripts share a
project resolver. It reads root `tsconfig.json`, falling back to `jsconfig.json`
when absent. Both support local `extends`, `baseUrl` and `paths`. Lazy imports
can include bundler comments. The script pass binds direct
`defineAsyncComponent` loaders and lazy entries in the `components` option.
The template pass owns the render edge from a tag to that component. See `score.json` for the exact facts it detects.

- `.vue` script blocks are not parsed, so every tag except `baseline` and
  `lazy-imports` starts near zero.
- HTML-id extraction matches any attribute ending in `id=`, so `:task-id`,
  `data-id`, and `:id` bindings become elements. Only the last dotted segment
  survives, so `:data-task-id="task.id"` becomes an element named `id`.
  `data-testid=` is not matched.
- `@/` imports resolve between `.ts` files through `tsconfig.json`, but not
  through `jsconfig.json`, and a `.ts` import of `@/....vue` becomes an external.
  A call to `useAuthStore()` imported through `@/` resolves to
  `external:symbol:@/stores/auth.useAuthStore` instead of the store.
- Object-literal methods in plain `.js` files become `method` symbols (Vuex
  getters, mutations, actions, mixin members, Pinia options actions). Arrow
  function getters do not. `this.x()` resolves inside a named
  `export const mixin = {...}` but not inside an anonymous `export default {...}`.
- Every Vuex getter and mutation gets a false CALLS edge to the module's
  `state()` function, because its `state` parameter is matched by name.
- `store.dispatch('ns/action')` becomes an EMITS edge to a channel, while
  `$emit` and `$on` are never matched as events.
- Client helpers that call `get('/path')` or `post('/path')` on a local HTTP
  wrapper get false HANDLES_ROUTE edges.
- A lazy `import()` that carries a `/* webpackChunkName */` comment is dropped.
- Calls inside vitest or jest `it(...)` blocks are attributed to the spec file,
  and no TESTS edges are emitted.
