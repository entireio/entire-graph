The tsconfig path alias `#app/types/api` in src/view.ts still resolves to
an external target. It should resolve to src/types/api.d.ts.

check: shows IMPORTS file:src/view.ts -> external:import:#app/types/api
check: lacks IMPORTS file:src/view.ts -> file:src/types/api.d.ts
