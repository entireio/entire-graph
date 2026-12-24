In the Lua file the symbol line ranges are shifted one line early after the
first function. `dump` is on line 2 but is reported as 1-2, and `calldump` is
on line 3 but reported as 2-3. Correct ranges are 2-2 and 3-3.

check: shows symbol Lua:h.lua:function:dump 1-2
check: shows symbol Lua:h.lua:function:calldump 2-3
