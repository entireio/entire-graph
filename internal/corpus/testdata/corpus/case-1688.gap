shadowed(Cache) calls Cache.create() on its parameter, and shadow.ts does
not import the class. The remaining CALLS edge incorrectly resolves that
receiver to the unrelated class method.

check: shows CALLS TypeScript:shadow.ts:function:shadowed -> TypeScript:cache.ts:method:Cache.create
