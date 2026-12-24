In every language here (C#, Java, Kotlin, C++), `C1` calling the one-argument
`Run`/`run`/`runo` with a string is linked to the two-parameter overload, the
same target as `C2`. The one-argument overload gets no caller, so the arity-
mismatched edge is wrong. C1 should resolve to the single-parameter overload.
