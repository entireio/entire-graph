PowerShell: `& Name`, `& "Name"`, `& 'Name'` and `. Name` with a literal
command name are now calls, and a `global:` function beside a plain one of
the same name binds `global:` calls to the first and other calls to the
second. Paths behind `.` are still dot-sourced; paths and expressions behind
`&` give no edge. The PowerShell identity revision is bumped, so cached
PowerShell extractions are rebuilt.
