JavaScript and TypeScript now link functions passed through JSX attributes,
conditional expressions, logical operators and destructuring defaults.
Vue and Svelte templates also link function bindings. These uses produce
`X-ENTIRE:REFERENCES` when the name resolves to one function. The JavaScript,
TypeScript, Vue and Svelte revisions refresh cached language results. The
core revision changes because these languages share the script resolver.

`neighbors` shows value uses alongside callers and adds `value_references`
and `value_references_total` to JSON. `impact` lists them under References.
