Zig: a nested type name now binds from the innermost enclosing container,
function or test outwards, also a test inside a container, so two structs that
each declare a nested `Inner` keep their `Inner.init()` calls and `Inner` type
relations apart, and a container's own `Inner` hides a file-level
`const Inner = @import(...)`. A call or signature type through a path now binds only to
what the path names: a member of a container declared in the file (`A.Inner`),
also in a function body from its declaration on, or of a file `@import` brings
in, following `const` aliases, `@This()` and `usingnamespace`, and also behind
a prefix type operator such as `?A.Inner` or `*const A.Inner`. A
path into a package outside the repository, such as `std.mem.eql(...)`,
`mem.eql(...)` after `const mem = std.mem;` or
`std.heap.ArenaAllocator.init(...)`, no longer binds to a local function or
type of the same last name, while a bare `eql(...)` still binds to the local
`eql`. Neither does a path through a `usingnamespace` of such a package, or
through `@import` of a package no build step of the repository may declare. A
path the lookup cannot resolve, such as a call through a variable a container
declares (`N.cache.clear()`), through a generic type (`Gen(u8).Inner.init()`),
through `@import` of a file the inventory does not hold or of a module named
by anything but a string literal, keeps the edges it had; an `@import` of a
committed link beside its target names the target. The
declaration of a function in a container declared in a function body is no
longer a call of a file-level function of the same name.
The Zig identity revision is raised, so cached Zig results from before this
change are rebuilt.
