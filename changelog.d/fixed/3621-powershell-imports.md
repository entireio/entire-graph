PowerShell `using module` directives now link to repository files, and
calls resolve to their exported functions. Quoted paths can contain literal
apostrophes and dollar signs. Missing or ambiguous modules stay unbound,
even when one copy is at the repository root. The PowerShell identity
revision advances so cached graphs pick up the corrected imports and calls.
