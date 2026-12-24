The fixture has `for (Foo x : xs) { x.go(); }`, `for (Foo x : fs)`, `Foo...
args` with `args[0].go()`, and `catch (Err e) { e.report(); }`. Only typed,
varLocal, twr and twrVar get CALLS edges, so Use.each, Use.arr, Use.varargs
and Use.caught are missing their calls to Foo.go and Err.report. The
annotation type Ann (p/Ann.java) with its members is also absent from symbols.

check: lacks CALLS Java:p/Use.java:method:Use.each -> Java:p/Foo.java:method:Foo.go
check: lacks CALLS Java:p/Use.java:method:Use.caught -> Java:p/Err.java:method:Err.report
check: lacks CALLS Java:p/Use.java:method:Use.arr -> Java:p/Foo.java:method:Foo.go
