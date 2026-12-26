C# static calls through a nested type, such as `Foo.Inner.Ping()`, now get a
`CALLS` edge to the method of that nested type. The first segment is looked
up as C# does (locals and parameters, members of the enclosing types, using
aliases, then the caller's namespaces and usings) and each later segment must
be a type nested in the one before, also for a namespace-qualified path
(`App.Core.Outer.Nested.Ping()`), a `global::` path and a using alias of the
outer or the nested type. `using static` now also brings the nested types of
the imported type. Same-named nested types under different outer types each
get their own callers, and a local, parameter or field named like the outer
type still hides it, also when declared with a verbatim `@` name, as does the
implicit `value` of a `set`, `init`, `add` or `remove` accessor.
