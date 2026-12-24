In Main.fs, `type Circle(r: float) = inherit Base()` and `interface IShape
with` produce no EXTENDS Circle -> Base or IMPLEMENTS Circle -> IShape edges.
No inheritance relations appear in the output.

check: lacks EXTENDS F#:Main.fs:type:Circle -> F#:Main.fs:type:Base
check: lacks IMPLEMENTS F#:Main.fs:type:Circle -> F#:Main.fs:type:IShape
