`a()` calls `this.#close()` and `b()` calls `this.$set()`, both defined in the
same class. Only `c -> plain` is recorded. CALLS `a -> K.#close` and `b ->
K.$set` are missing.

check: lacks CALLS TypeScript:c.ts:method:K.a -> TypeScript:c.ts:method:K.#close
check: lacks CALLS TypeScript:c.ts:method:K.b -> TypeScript:c.ts:method:K.$set
