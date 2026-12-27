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
skip incompatible class overloads and stay unresolved when the choice
depends on an unknown type. Explicit type arguments rule out overloads
with a different number of type parameters. When fixed and repeated
parameters match equally well, the fixed overload wins. Calls stay
unresolved when only the repeated match is exact and the fixed overload
also applies. Scala revision 15 refreshes cached parent and call relations.
