`a()` calls `this.#close()` and `b()` calls `this.$set()`, both defined in the
same class. Only `c -> plain` is recorded. CALLS `a -> K.#close` and `b ->
K.$set` are missing.
