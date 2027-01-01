JavaScript and TypeScript now link functions passed through JSX attributes,
conditional expressions, logical operators and destructuring defaults.
Vue and Svelte templates also link function bindings. These uses produce
`X-ENTIRE:REFERENCES` when the name resolves to one function. A quoted
or computed literal field that hides a method prevents a value reference
to that method. The JavaScript and TypeScript revisions refresh these
class member lookups. Vue and Svelte revisions refresh template results.
The core revision refreshes shared resolution for reassigned exports,
overloads and callbacks exposed by Vue `setup()` under local or imported names.

`neighbors` shows value uses alongside callers and adds `value_references`
and `value_references_total` to JSON. `impact` lists them under References.
Cached lookups keep test-scope markers for functions used only as values
so `--exclude-tests` filters those uses too.
