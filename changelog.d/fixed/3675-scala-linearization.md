The full profile resolves Scala `this.go()` calls in trait linearization
order. In `class Both extends Root with Left with Right`, an override
in `Right` wins. An uncertain parent order leaves the inherited call
unresolved. Scala revision 6 refreshes cached graphs for this change.
