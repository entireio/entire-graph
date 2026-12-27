In plain.lua, `local function run()` begins on line 5, but the symbol
Lua:plain.lua:function:run is recorded as 3-7, so it overlaps the end line of
add (1-3). typed.luau has the same shift: first is 5-9 (should start at 7),
and run is 9-15 (should start at 11). Each function's start line is wrongly
set to the previous function's end line. Only typed.luau's add starts right
(3-5): the type alias before it is erased Luau syntax, and a declaration with
erased syntax in that span starts at its own keyword.
The plain.lua file parses without errors, so its ranges should be exact.

check: shows symbol Lua:plain.lua:function:run 3-7
check: shows symbol Lua:typed.luau:function:first 5-9
check: shows symbol Lua:typed.luau:function:run 9-15
