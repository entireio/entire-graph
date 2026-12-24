In App.use, self.greet("x") with self typed App resolves to
App.greet#sig:8679... (the greet inside the anonymous Greeter, line 4) instead
of the real App.greet at line 11. Also App.make gets a CALLS edge to the
anonymous greet although make never calls greet. Correct output would resolve
use -> the line-11 greet and omit the make -> greet edge.
