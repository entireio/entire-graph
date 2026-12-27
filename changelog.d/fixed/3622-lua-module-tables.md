In Lua and Luau, `def` now finds local tables that a file returns or gives
function members, and `neighbors` lists their functions. Calls through
`require` follow the returned table when the target is known.
