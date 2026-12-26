Zig: a nested type name now binds from the innermost enclosing container,
function or test outwards, also a test inside a container, so two structs that
each declare a nested `Inner` keep their `Inner.init()` calls and `Inner` type
relations apart. A call or signature type through a path now binds only to
what the path names: a member of a container declared in the file (`A.Inner`),
also in a function body from its declaration on, or of a file `@import` brings
in, following `const` aliases, `@This()` and `usingnamespace`, and also behind
a prefix type operator such as `?A.Inner` or `*const A.Inner`. A
path into a package outside the repository, such as `std.mem.eql(...)`,
`mem.eql(...)` after `const mem = std.mem;` or
`std.heap.ArenaAllocator.init(...)`, no longer binds to a local function or
type of the same last name, while a bare `eql(...)` still binds to the local
`eql`. The declaration of a function in a container declared in a function
body is no longer a call of a file-level function of the same name.
