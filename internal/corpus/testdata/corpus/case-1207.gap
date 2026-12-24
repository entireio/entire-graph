run calls std.debug.print(...), which is the external standard library, but a
CALLS edge run -> the local fn print is recorded with exact resolution. The
call should not resolve to the unrelated local function.
