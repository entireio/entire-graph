In every language here (C#, Java, Kotlin, C++), `C1` calling the one-argument
`Run`/`run`/`runo` with a string is linked to the two-parameter overload, the
same target as `C2`. The one-argument overload gets no caller, so the arity-
mismatched edge is wrong. C1 should resolve to the single-parameter overload.

check: shows CALLS C#:Over.cs:method:OverC.C1 -> C#:Over.cs:method:OverC.Run#sig:0eae5ac22152b3b6
check: shows CALLS Java:Over.java:method:OverJ.c1 -> Java:Over.java:method:OverJ.run#sig:abf2b6dac10f89a4
check: lacks CALLS Kotlin:Over.kt:method:OverK.c1 -> Kotlin:Over.kt:method:OverK.run#sig:cd4591fc8a821ecb
