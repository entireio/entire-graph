The full profile resolves Scala calls on `this` in trait linearization
order. In `class Both extends Root with Left with Right`, an override in
`Right` wins even when it inherits a default argument. Lookup respects
generic overrides, abstract declarations and local bindings. A method-local
import can shadow an inherited method for bare calls within its scope.
Root-qualified parents and parents following an early initializer retain
their inheritance links. Ambiguous calls stay unresolved. Scala revision
10 refreshes cached parent and call relations.
