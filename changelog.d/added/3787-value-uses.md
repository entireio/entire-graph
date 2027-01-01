JavaScript and TypeScript now link functions passed through JSX attributes,
conditional expressions, logical operators and destructuring defaults.
Vue and Svelte templates also link function bindings. These uses produce
`X-ENTIRE:REFERENCES` when the name resolves to one function. The JavaScript,
TypeScript, Vue and Svelte revisions refresh cached language results. The
core revision refreshes shared resolution for reassigned exports, overloads
and callbacks exposed by Vue `setup()` under local or imported names.

`neighbors` shows value uses alongside callers and adds `value_references`
and `value_references_total` to JSON. `impact` lists them under References.
Cached lookups keep test-scope markers for functions used only as values
so `--exclude-tests` filters those uses too.
