The full profile resolves Scala calls on `this` in trait linearization
order. In `class Both extends Root with Left with Right`, an override in
`Right` wins even when it inherits a default argument. Lookup respects
generic overrides, abstract declarations and local bindings. A block import
that competes with an inherited method leaves the bare call unresolved.
Infix operators ending in a colon use the receiver on the right.
Root-qualified parents and parents following an early initializer retain
their inheritance links. Ambiguous calls stay unresolved. Scala revision
11 refreshes cached parent and call relations.
