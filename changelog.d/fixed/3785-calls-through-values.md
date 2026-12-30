The full profile now links many calls it missed. For JavaScript, TypeScript and
Python these are calls inside template strings and f-strings, calls of nested
functions, private members, `super` calls, and methods called on loop
variables, callback parameters and elements of typed collections. Python also
reads quoted annotations, and definitions named like library types, such as
`URL`, are linked. Go `range` variables, C# `foreach` variables and typed
locals, Rust `for` variables, and Ruby `super` and instance variables bind too.
A TypeScript call on any receiver of unknown type (a field, a parameter or a
local) no longer links to a method of the enclosing class only because it has
the same name. A C# call on a typed receiver goes to the overload that takes
its number of arguments, when only one does. A method that returns its receiver
gives the caller's class, Python names declared `global` or `nonlocal` are read
in the scope they name, and a local given what a method of a new object
returns, as in `new Order().copy()`, is no longer read as an `Order` unless
that method returns one.
