Lua symbol ranges are off by one after the first function. `gsave` is on line
2 but reported 1-2, `callg` on line 3 reported 2-3, and in h.lua `dump`,
`calldump`, `other` and `callother` each start one line too early. Correct
output would show 2-2, 3-3 and so on.

check: shows symbol Lua:g.lua:function:gsave 1-2
check: shows symbol Lua:g.lua:function:callg 2-3
check: shows symbol Lua:h.lua:function:other 3-4
