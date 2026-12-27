The full profile resolves Scala calls on `this` in trait linearization
order. In `class Both extends Root with Left with Right`, an override in
`Right` wins even when it inherits a default argument. Ambiguous calls
stay unresolved. Scala revision 7 refreshes cached calls for this change.
