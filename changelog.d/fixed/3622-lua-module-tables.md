Lua and Luau now expose a local table as a module when the file returns it
or gives it function members. `def` finds the table and `neighbors` lists
its functions through `CONTAINS`. The Lua identity revision increases so
cached graphs pick up the new symbols and ownership.
