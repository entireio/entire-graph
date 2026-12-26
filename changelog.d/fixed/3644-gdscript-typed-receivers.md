GDScript calls on a parameter, local variable, constant or class member that
is declared with a class, whatever is assigned to it, or that is inferred or
untyped and only ever given `Class.new()` of one class, by its class name or
by constants or variables that preload its script, resolve to that class's
method, and `super.name()` resolves to the parent script's method; a method
the class inherits resolves to the nearest parent that declares it. A
connected signal records `LISTENS_ON` from the handler method to the signal,
which `capabilities` now lists for GDScript, and a call on an autoload
singleton declared in `project.godot` resolves to its script. An untyped
receiver, an inferred one given another kind of value, or one in a node path
such as `$Name`, still gives no edge, and so does a class written through a
parameter, local, loop, lambda or pattern variable or member that shares its
first name, such as `Factory.Helper.new()` where `Factory` is a parameter.
A function body written on its signature line resolves like the same
statements on the following lines, and lambdas nested past the limit on one
line report a partial failure. GDScript's identity revision rises, so cached
GDScript extractions are rebuilt once.
