TypeScript and JavaScript calls, `new` expressions and `extends` clauses
that name a top-level `const` alias, such as `export const run = baseRun`
or `const Store = BaseStore; export { Store }`, now lead to the aliased
function or class, in the same file and through imports, following chains
of such aliases up to eight steps. A `const` initialised by a call or any
other expression is still not an alias. An `extends` clause that names a
class through a default import or a renaming re-export now leads to that
class instead of an external type.
