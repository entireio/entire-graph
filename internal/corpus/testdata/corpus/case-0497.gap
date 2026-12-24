In caller(), process is a local lambda declared on line 4, so process(1) calls
the lambda, not the global process(). The output still has CALLS caller ->
process (exact), which is the shadowed global; that edge should be absent. The
call to real() on line 6 (global real, not shadowed in caller) has no CALLS
caller -> real edge, which should exist.

check: shows CALLS C++:a.cpp:function:caller -> C++:a.cpp:function:process
check: lacks CALLS C++:a.cpp:function:caller -> C++:a.cpp:function:real exact
