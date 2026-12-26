Lua symbol ranges are off by one: `beta` is on line 2 but reported 1-2,
`gamma` on line 3 reported 2-3, and likewise `dumpx` and `calldumpx`. Each
symbol should span only its own line.

check: shows symbol Lua:k.lua:function:beta 1-2
check: shows symbol Lua:k.lua:function:gamma 2-3
