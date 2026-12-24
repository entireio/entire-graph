The Ruby class Plain < Base has no EXTENDS/INHERITS edge to Ruby Base, and
Plain.go calling render has no CALLS edge to Base.render. The equivalent
Python classes in the same fixture do get EXTENDS, INHERITS and CALLS edges.
Correct output would give the Ruby classes Plain and Other the same relations
to Base.
