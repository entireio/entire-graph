`run()` calls `this.#close()` and `this.$set()`, and both are defined in the
class. Only the `_updateHash` call is recorded. The CALLS edges `run ->
#close` and `run -> $set` are missing, while the same-class calls to plainly
named methods resolve.

check: lacks CALLS TypeScript:info.ts:method:ExportsInfo.run -> TypeScript:info.ts:method:ExportsInfo.#close
check: lacks CALLS TypeScript:info.ts:method:ExportsInfo.run -> TypeScript:info.ts:method:ExportsInfo.$set
