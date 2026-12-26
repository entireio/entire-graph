C# static calls through a nested type, such as `Foo.Inner.Ping()`, now get a
`CALLS` edge to the method of that nested type. The first segment is looked
up as C# does (locals and parameters, then members of each enclosing type and
of its bases, nearest level first, then the namespaces with their using
aliases, `using static` members and usings) and each later segment must
be a type nested in the one before, also for a namespace-qualified path
(`App.Core.Outer.Nested.Ping()`), a `global::` path and a using alias of the
outer or the nested type. `using static` now also brings the nested types of
the imported type. Same-named nested types under different outer types each
get their own callers, and a value named like the outer type still hides it:
a local, parameter, field, property, method, event, constant or enum member,
also one inherited from a base or brought in by `using static`, and also when
declared with a verbatim `@` name, as does the implicit `value` of a `set`,
`init`, `add` or `remove` accessor. A
declaration the caller cannot access (a `private` member outside its type, a
`protected` one outside its type and the types deriving from it, or a nested
type of an inaccessible type) neither binds, hides nor makes the lookup
ambiguous, also among the nested types a `using static` brings.
