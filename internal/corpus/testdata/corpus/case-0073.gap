The file `rscript` with shebang `#!/usr/bin/env Rscript` is not indexed, while
the pyscript and shscript shebang files are. It is absent from files and
script_fn is missing from symbols, with no partial failure.

check: lacks file "rscript"
check: lacks symbol R:rscript:function:script_fn 
