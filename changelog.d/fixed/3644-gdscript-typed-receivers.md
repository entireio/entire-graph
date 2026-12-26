GDScript calls on a typed parameter or local variable, or on a local built
with `Class.new()`, resolve to that class's method, and `super.name()`
resolves to the parent script's method; a method the class inherits resolves
to the nearest parent that declares it. An untyped receiver still gives no
edge.
