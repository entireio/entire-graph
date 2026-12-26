C# static calls through a nested type, such as `Foo.Inner.Ping()`,
`App.Core.Outer.Nested.Ping()`, `global::Outer.Inner.Ping()` or a call
through a using alias of the outer type, now get a `CALLS` edge to the method
of the nested type in the full profile, and `using static T` also brings T's
nested types. Where a value hides the type or C# could pick another
declaration, no edge is given; see `docs/language-support.md`.
