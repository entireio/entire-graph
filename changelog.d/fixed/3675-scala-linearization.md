The full profile resolves Scala calls on `this` in trait linearization
order. In `class Both extends Root with Left with Right`, an override in
`Right` wins even when it inherits a default argument. Lookup respects
generic overrides, abstract declarations and local bindings. A block import
that competes with an inherited method leaves the bare call unresolved.
Infix operators ending in a colon use the receiver on the right.
Root-qualified parents and parents following an early initializer retain
their inheritance links. Nested classes can use types inherited by their
enclosing class, including through a shared ancestor. An external base of
the enclosing class no longer hides a visible package type. Literal calls
skip incompatible class overloads, including a class named `Int` that
shadows `scala.Int`. Ambiguous imports leave the choice unresolved.
Explicit type arguments rule out overloads with a different number of
type parameters. Renaming a method type parameter preserves its override.
A unique bounded method or inherited JVM method can still win. Lookup
prefers methods that need no defaults, then favors fixed arity for
equivalent matches. When only the repeated match is exact and the fixed
method also applies without defaults, the call stays unresolved.
Array overloads distinguish imported types with the same name. A
unique method remains callable through an abstract or inherited type
binding even when another parent is unknown. An integer literal must
fit the range of a `Byte`, `Short` or `Char` parameter before the method
can win. Local objects can qualify parents and imported helpers within
their block. An override keeps its inherited default arguments when an
unknown mixin hides the base method. Calls such as `Outer.this.go()`
resolve on the named enclosing template, even when an inner class has
its own `go`. A call such as `this.go(1)` can reach a parameterless
`def go: Int => Int` when no direct overload applies. In Scala 2, a
parameterless override of `def go()` still receives `this.go()`, and
`this.go(1, 2)` can reach a method taking one `(Int, Int)` tuple when no
direct overload applies. An unknown tuple alias can no longer cause a
different overload to win by default. A method accepting `Unit` can take
a discarded literal when no ordinary conversion applies. A local function
in a field initializer no longer hides a member with the same name from
`this` or from calls outside the block. The Scala revision change
refreshes cached calls.
