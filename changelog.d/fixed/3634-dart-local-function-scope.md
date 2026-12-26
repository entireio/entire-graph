Dart: a call binds to a local function only inside the block that declares
it and after its declaration, in functions, methods and closures alike. A
same-named call in another function, a call through a receiver, and an
awaited call no longer link to a function nested elsewhere, and inside a
method the class's other methods no longer reach it.
