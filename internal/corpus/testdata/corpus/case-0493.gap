The union Value has only data fields i and f and a bodiless method declaration
get(), but the output contains CALLS Value.f -> Value.get and CALLS Value.i ->
Value.get. Fields cannot call anything and no call expression exists, so these
edges should not be emitted.
