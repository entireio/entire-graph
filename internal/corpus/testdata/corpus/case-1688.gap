shadowed(Cache) takes a parameter named Cache and calls Cache.create() on it,
and shadow.ts does not import the class. Yet the output emits CALLS shadowed
-> cache.ts:Cache.create and USES_TYPE -> class Cache. A parameter shadows the
class, so neither edge should exist.
