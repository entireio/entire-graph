Zig: a nested type name now binds from the innermost enclosing container,
function or test outwards, also a test inside a container, so two structs that
each declare a nested `Inner` keep their `Inner.init()` calls and `Inner` type
relations apart. A call or signature type through a path now binds only to
what the path names: a member of a container declared in the file (`A.Inner`),
or of a file `@import` brings in, following `const` aliases and `@This()`. A
path into a package outside the repository, such as `std.mem.eql(...)`,
`mem.eql(...)` after `const mem = std.mem;` or
`std.heap.ArenaAllocator.init(...)`, no longer binds to a local function or
type of the same last name, while a bare `eql(...)` still binds to the local
`eql`.
