C# static calls through a nested type, such as `Foo.Inner.Ping()`, now get a
`CALLS` edge to the method of that nested type. The path is resolved segment
by segment, also through a namespace (`App.Core.Outer.Nested.Ping()`),
`global::`, a using alias of the outer or the nested type, and `using static`,
which now also brings the nested types of the imported type. Same-named nested
types under different outer types each get their own callers, and a local,
parameter or member named like the outer type still hides it.
