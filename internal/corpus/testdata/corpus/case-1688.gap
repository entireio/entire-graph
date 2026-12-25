shadowed(Cache) takes a parameter named Cache and calls Cache.create() on it,
and shadow.ts does not import the class. The output still emits USES_TYPE ->
class Cache. A parameter shadows the class, so that edge should not exist.

check: shows USES_TYPE TypeScript:shadow.ts:function:shadowed -> TypeScript:cache.ts:class:Cache
