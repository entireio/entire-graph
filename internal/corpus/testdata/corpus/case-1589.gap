class Plain < Base produces no INHERITS/EXTENDS edge to Base, and Plain.go
calling render produces no CALLS edge to Base.render. The output has no
relations at all. Correct output would show Plain -> Base inheritance and go
-> Base.render.
