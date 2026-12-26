Lua function ranges start one line early: A.m is 2-3 (declared on line 3) and
A.s is 3-4 (declared on line 4), so A.m and A.s overlap.

check: shows symbol Lua:a.lua:function:A.m 2-3
check: shows symbol Lua:a.lua:function:A.s 3-4
