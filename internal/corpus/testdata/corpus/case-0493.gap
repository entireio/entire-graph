The union Value has only data fields i and f and a bodiless method declaration
get(), but the output contains CALLS Value.f -> Value.get and CALLS Value.i ->
Value.get. Fields cannot call anything and no call expression exists, so these
edges should not be emitted.

check: shows CALLS C++:u.cpp:field:Value.f -> C++:u.cpp:method:Value.get#sig:e3a5642a610a4524
check: shows CALLS C++:u.cpp:field:Value.i -> C++:u.cpp:method:Value.get#sig:e3a5642a610a4524
