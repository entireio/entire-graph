`c1` calls `run("x")` with one argument, yet the CALLS edge goes to the two-
parameter overload `run(int x, int y)` (sig abf2...). The one-argument call
should resolve to `run(String s)` (sig cbc1...). `c1` and `c2` both point to
the same overload, so the String overload gets no caller.

check: shows CALLS Java:Over.java:method:Over.c1 -> Java:Over.java:method:Over.run#sig:abf2b6dac10f89a4
check: lacks CALLS Java:Over.java:method:Over.c1 -> Java:Over.java:method:Over.run#sig:cbc16e1a7dbd6b29
