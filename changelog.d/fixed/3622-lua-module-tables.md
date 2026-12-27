Lua and Luau now expose a local table as a module when the file returns it
or gives it function members. `def` finds the table and `neighbors` lists
its functions through `CONTAINS`. Calls through `require` follow the
returned table and skip private members. The Lua identity revision
increases so cached graphs refresh symbols, ownership and imported calls.
