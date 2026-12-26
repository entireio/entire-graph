Zig: a method call on a value now binds to the method of the value's declared
type: a parameter (`l: *Lexer`), a local (`var l: Lexer = ...`,
`const l = Lexer{...}`), a field (`self.lexer.deinit()`) and a type of another
file (`*other.Lexer`), through single-item pointers (`*T`, `p.*`) and
optionals (`?*T`, `o.?`, `if (o) |x|`). A local initialised from a call
(`var l = Lexer.init()`, `try Lexer.open()`, `make()`, `l.clone()`) takes the
type that function declares it returns. Two types with a method of the same
name are told apart by the receiver's type, a known type that lacks the method
or a type outside the repository (`std.mem.Allocator`) gives no edge, and a
receiver whose type the tree cannot read (`anytype`, a `comptime T: type`
parameter, a slice, a generic instance) keeps the edges it had. The Zig
identity revision is raised, so cached Zig results from before this change are
rebuilt.
