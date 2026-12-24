f() calls after() unconditionally at the end, outside the #if/#elif/#else
block. The output has CALLS f -> a, b and c but no CALLS f -> after. The call
after the #endif is lost. Correct output would include CALLS f -> after.

check: lacks CALLS C:f.c:function:f -> C:f.c:function:after
