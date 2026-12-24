Lua symbol ranges are off by one after the first function. `gsave` is on line
2 but reported 1-2, `callg` on line 3 reported 2-3, and in h.lua `dump`,
`calldump`, `other` and `callother` each start one line too early. Correct
output would show 2-2, 3-3 and so on.
