Lua function ranges begin on the previous line's last line: helper is 1-4
(should be 2-4), Addon.Method 4-7 (should be 5-7), Addon.Static 7-10 (should
be 8-10), Addon.Other 10-13 (should be 11-13), so adjacent functions overlap.

check: shows symbol Lua:addon.lua:function:helper 1-4
check: shows symbol Lua:addon.lua:function:Addon.Method 4-7
