Zig: a method call on a value now binds to the method of the value's declared
type: a parameter (`l: *Lexer`), a local (`var l: Lexer = ...`,
`const l = Lexer{...}`), a field (`self.lexer.deinit()`) and a type of another
file (`*other.Lexer`), also a whole file used as a type
(`const Tok = @import("Tok.zig")`, a file-level `@This()`), through
single-item pointers (`*T`, `p.*`) and optionals (`?*T`, `o.?`,
`if (o) |x|`). A local initialised from a call (`var l = Lexer.init()`,
`try Lexer.open()`, `make()`, `l.clone()`) takes the type that function
declares it returns. Two types with a method of the same name are told apart
by the receiver's type. A method the type declares as an alias
(`pub const deinit = Impl.cleanup`, also an alias of an alias) binds to the
function the alias names; an alias the tree cannot follow, or one that names
no function, gives no edge. Such a call is no longer bound to a file-level
function of the same name, and a known type that lacks the method or a type
outside the repository (`std.mem.Allocator`) gives no edge. A receiver whose
type the tree cannot read (`anytype`, a `comptime T: type` parameter, a
package's type, a slice, a generic instance) keeps the edges it had. The Zig
identity revision is raised, so cached Zig results from before this change are
rebuilt.
