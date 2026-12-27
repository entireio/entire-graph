Lua and Luau now expose a local table as a module when the file returns it
or gives it function members. `def` finds the table and `neighbors` lists
its functions through `CONTAINS`. Calls through `require` follow the
returned binding, including nested members, copied function references
and tables returned through `setmetatable`. Writes through an alias update
the original table or subtable. Replacing a subtable leaves existing
aliases attached to the previous one. Parallel assignments resolve each
member against the table it referred to before the first write.
Conditional aliases share up to 64 possible tables. Beyond that limit,
a write can rule out calls to the same field on any existing table.
A computed key can rule out calls to all existing fields.
A function assigned in a `do` block stays callable through the returned
table. Loop writes account for aliases from earlier iterations. If the
resolver needs more than 32 loop revisits in a file, it keeps declarations
and leaves calls to that file’s exports unresolved.
Bracket writes invalidate only the export paths they can replace.
Ambiguous returns stay unresolved.
A function that a computed constructor key could overwrite still appears
under its table, but calls through `require` no longer target it.
Functions on the same line keep their lexical owners regardless of name
order. The Lua identity revision increases so cached graphs refresh symbols,
ownership and imported calls.
