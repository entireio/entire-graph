PowerShell `using module` directives now link to repository files, and
calls resolve to their exported functions. Graph keeps literal module
imports with missing or ambiguous targets as unbound imports. The PowerShell
identity revision advances so cached graphs include these edges.
