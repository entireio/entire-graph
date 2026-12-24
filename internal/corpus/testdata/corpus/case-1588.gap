class Circle < Base has no INHERITS or EXTENDS edge to Base, although the
mixins (Drawable, Countable, Loggable) do get INHERITS edges. Superclass
inheritance is the most basic relation here and is missing. Correct output
would include Circle -> Base.
