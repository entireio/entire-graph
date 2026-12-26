In child.ts, `other()` calls `super.ping()`, but the CALLS edge goes to
`Child.ping` (the override in the same class) instead of `Base.ping`. `super.`
must skip the subclass's own method. `Child.ping`'s own `super.ping()` gets no
edge to Base.ping.

check: shows CALLS TypeScript:child.ts:method:Child.other -> TypeScript:child.ts:method:Child.ping
check: lacks CALLS TypeScript:child.ts:method:Child.other -> TypeScript:base.ts:method:Base.ping
