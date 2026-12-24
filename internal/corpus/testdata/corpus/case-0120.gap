In Main.fs, `type Circle(r: float) = inherit Base()` and `interface IShape
with` produce no EXTENDS Circle -> Base or IMPLEMENTS Circle -> IShape edges.
No inheritance relations appear in the output.
