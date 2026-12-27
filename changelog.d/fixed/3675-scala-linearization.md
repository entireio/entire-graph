The full profile resolves Scala calls on `this` in trait linearization
order. In `class Both extends Root with Left with Right`, an override in
`Right` wins even when it inherits a default argument. Lookup respects
generic overrides, abstract declarations, imported helpers and local
bindings. Root-qualified parents and parents following an early initializer
retain their inheritance links. Ambiguous calls stay unresolved. Scala
revision 9 refreshes cached parent and call relations.
