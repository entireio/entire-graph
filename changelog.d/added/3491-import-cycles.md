`entire graph cycles` lists file import cycles and marks possible breaks
where the graph records a function-local import or a Python `TYPE_CHECKING`
guard. `--condensed` shows every component and highlights pairs connected
by a single import. Core revision 63 refreshes shared import records so
incremental indexes reuse parsed sites, ignore shadowed paths and keep
an edge unmarked when any import of the same file runs eagerly. Python
revision 3 and JavaScript and TypeScript revision 6 refresh imports that
use a loader or path declared after the function that captures it. The
script revisions also restore cycles through `createRequire` called on
namespace and default imports from `module` or `node:module`. Default
parameter values can load a dependency through an outer `require` even
when the function body declares its own `require`. Revision 6 also restores
dynamic imports whose paths come from a known assignment in the visible
scope. An uncertain write prevents reuse of a stale path. Bash revision 3
refreshes function-local imports relative to the script directory. An eager
import of the same file through either path form keeps the edge unmarked.
