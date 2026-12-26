PowerShell `using module` directives now link to repository files, and
calls resolve to their exported functions. A filename such as `Rates.psm1`
or `Rates.psd1` resolves relative to the declaring script even without `./`.
Quoted paths can contain literal apostrophes and dollar signs. Missing
files and ambiguous module names stay unbound, even when one copy is at
the repository root. Unbound imports that differ only in case share one
external ID across files. Full evidence preserves the original spelling.
The PowerShell identity revision advances so cached graphs pick up the
corrected imports and calls.
