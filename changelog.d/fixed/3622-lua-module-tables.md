Lua and Luau now expose a local table as a module when the file returns it
or gives it function members. `def` finds the table and `neighbors` lists
its functions through `CONTAINS`. Calls through `require` follow the
returned binding, including nested members, explicit function references
and tables returned through `setmetatable`. Bracket writes invalidate
only the export paths they can replace. Ambiguous returns stay unresolved.
Functions on the same line keep their lexical owners regardless of name
order. The Lua identity revision increases so cached graphs refresh symbols,
ownership and imported calls.
