TypeScript and JavaScript calls, `new` expressions and class `extends`
clauses that name a top-level `const` alias, such as `export const run =
baseRun` or `const Store = BaseStore; export { Store }`, now lead to the
aliased function or class, in the same file and through imports, following
chains of such aliases up to eight steps. An alias of an imported default
export, named or anonymous, leads where the default import itself does, and
a function whose parameter shares its name is still an alias target.
A `const` initialised by a call or any other expression is still not an
alias, and an interface's
`extends` or an `implements` clause keeps naming the type. An `extends`
clause that names a class through a default import or a renaming re-export
now leads to that class instead of an external type.
The JavaScript and TypeScript identity revisions are raised, so cached
graphs of those languages, and of Vue, Svelte and Astro files, are rebuilt
with the new edges.
