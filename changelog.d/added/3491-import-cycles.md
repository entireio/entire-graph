`entire graph cycles` lists file import cycles and marks possible breaks
where the graph records a function-local import or a Python `TYPE_CHECKING`
guard. `--condensed` shows every component and highlights pairs connected
by a single import. Core revision 63 refreshes shared import records so
incremental indexes reuse parsed sites, ignore shadowed paths and keep
an edge unmarked when any import of the same file runs eagerly. Revision 2
for Python, JavaScript and TypeScript refreshes imports that use a loader
or path declared after the function that captures it.
