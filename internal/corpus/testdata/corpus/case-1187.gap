Lua function symbols start one line too early: helper is 2-3 (declared on line
3), Addon.Method 3-4 (line 4), Addon.Static 4-5 (line 5) and M.go 1-2 (line
2). The ranges overlap the previous statement.

check: shows symbol Lua:addon.lua:function:helper 2-3
check: shows symbol Lua:util.lua:function:M.go 1-2
