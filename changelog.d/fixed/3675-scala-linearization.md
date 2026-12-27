The full profile resolves Scala calls on `this` in trait linearization
order. In `class Both extends Root with Left with Right`, an override in
`Right` wins even when it inherits a default argument. Lookup respects
generic overrides, abstract declarations and local bindings. Ambiguous
calls stay unresolved. Scala revision 8 refreshes cached parent and call
relations.
