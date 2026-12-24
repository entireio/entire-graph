The file `runme` with shebang `#!/usr/bin/env Rscript` is not indexed at all:
it is absent from files and script_fn is not in symbols, with no partial
failure. Correct output would include file runme as R with function script_fn
and CALLS script_fn -> helper_fn.

check: lacks file "runme"
check: lacks symbol R:runme:function:script_fn 
