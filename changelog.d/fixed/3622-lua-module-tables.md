Lua and Luau now expose a local table as a module when the file returns it
or gives it function members. `def` finds the table and `neighbors` lists
its functions through `CONTAINS`. Calls through `require` follow the
returned binding, including nested members, explicit function references
and tables returned through `setmetatable`. Returning a local alias keeps
the original table’s exports. Writes through either name update them.
A function assigned in a `do` block stays callable through the returned
table. A write through a loop alias also affects tables assigned to that
alias on earlier iterations. Bracket writes invalidate only the export
paths they can replace. Ambiguous returns stay unresolved.
A function that a computed constructor key could overwrite still appears
under its table, but calls through `require` no longer target it.
Functions on the same line keep their lexical owners regardless of name
order. The Lua identity revision increases so cached graphs refresh symbols,
ownership and imported calls.
