Imports of './api' and './types' resolve to external:import:./api and
external:import:./types even though api.d.ts and types/index.d.ts exist in the
fixture. As a result run's calls to fetchIt() and mk() get no CALLS edges to
the declared functions, and no file-level IMPORTS edges to those declaration
files. Correct output would resolve both imports to the .d.ts files and link
the calls.
