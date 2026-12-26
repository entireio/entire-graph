GDScript calls on a typed parameter, local variable or class member, or on a
local built with `Class.new()`, resolve to that class's method, and
`super.name()` resolves to the parent script's method; a method the class
inherits resolves to the nearest parent that declares it. A connected signal
records `LISTENS_ON` from the handler method to the signal, which
`capabilities` now lists for GDScript, and a call on an autoload singleton
declared in `project.godot` resolves to its script. An untyped receiver still
gives no edge.
