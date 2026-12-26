PowerShell `using module` directives now link to repository files, and
calls resolve to their exported functions. Use `./Rates.psm1` or
`./Rates.psd1` to select a file beside the script. Bare names keep their
suffixes when Graph looks up a module by name.
Quoted paths can contain literal apostrophes and dollar signs. Missing
files and ambiguous module names stay unbound, even when one copy is at
the repository root. Unbound imports that differ only in case share one
external ID across files. Full evidence preserves the original spelling.
The PowerShell identity revision advances so cached graphs pick up the
corrected imports and calls.
