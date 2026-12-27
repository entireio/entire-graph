Lua and Luau now expose a local table as a module when the file returns it
or gives it function members. `def` finds the table and `neighbors` lists
its functions through `CONTAINS`. Calls through `require` follow the
returned binding, including nested members, explicit function references
and tables returned through `setmetatable`. Ambiguous returns stay
unresolved. The Lua identity revision increases so cached graphs refresh
symbols, ownership and imported calls.
