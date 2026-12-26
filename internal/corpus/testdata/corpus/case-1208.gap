main calls list.deinit() on a std.ArrayList value, yet it gets an exact CALLS
edge to the local free function deinit. The std.ArrayList(u8).init(...) call
is correctly not linked to the local init, so the deinit edge is a wrong-
target resolution.

check: shows CALLS Zig:a.zig:function:main -> Zig:a.zig:function:deinit
