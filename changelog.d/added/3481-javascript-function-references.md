`impact` lists function values under References, separate from Callers.
The Rust engine records callbacks, stored functions and defaults as
`X-ENTIRE:REFERENCES` in JavaScript, TypeScript and Vue, Svelte and Astro
scripts in fast and full snapshots. Full snapshots also record Python
function values. The JavaScript, Python and core revisions refresh cached
results for lexical bindings and the shared script resolver. After a scope
timeout the resolver reports the missing references without retrying the
same script for function values. A successful scan with no local scope
data still records imported callbacks. Top-level script references belong
to the component when one is present.
