src/rel.ts imports `./types/api`, and src/types/api.d.ts exists, so the
relative import resolves to it. The output records IMPORTS file:src/rel.ts ->
external:import:./types/api as unresolved. It also has no CALLS go ->
fetchUser, although fetchUser is defined in api.d.ts. view.ts's
`#app/types/api` import is likewise left external. Correct output would
resolve both imports to file:src/types/api.d.ts and add the call edge.
