`entire graph cycles` lists file import cycles and marks possible breaks
where the graph records a function-local import or a Python `TYPE_CHECKING`
guard. `--condensed` shows every component and highlights pairs connected
by a single import. The core revision increases to 62 so cached graphs
refresh the shared import evidence and drop false imports from shadowed
loaders.
