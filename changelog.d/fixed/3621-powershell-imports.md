PowerShell `using module` directives now link to repository files, and
calls resolve to their exported functions. Use `./Rates.psm1` or
`./Rates.psd1` to select a file beside the script. Bare names keep their
suffixes when Graph looks up a module by name.
Both `using module` and `Import-Module` honor explicit filenames and
resolve directory paths such as `./Rates/` to the module inside the
directory. If `Rates/` contains only a README, `Import-Module ./Rates`
stays unbound even when `Rates.psm1` exists beside the directory.
Quoted paths support literal apostrophes and escaped dollar
signs. Missing files and ambiguous module names stay unbound, even when
one copy is at the repository root. Missing script-relative paths now
identify the file relative to the declaring script, so scripts in
different directories can refer to distinct missing modules. Equivalent
paths and case variants of a module name share an external ID. Full
evidence preserves the original spelling.
The PowerShell identity revision advances so cached graphs pick up the
corrected imports and calls.
