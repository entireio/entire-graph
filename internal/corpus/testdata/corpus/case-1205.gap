Other.run calls b.compute() where b is a Box, and Box has no compute method,
yet a CALLS edge to the unrelated free function compute is recorded with exact
resolution. Method calls on a typed receiver should not resolve to a free
function.

check: shows CALLS Zig:a.zig:method:Other.run -> Zig:a.zig:function:compute
