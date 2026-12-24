In lam.cpp, lamcaller declares a local lambda named process and calls it, so
process(1) does not call the global process(). The output has CALLS lamcaller
-> process (exact), which resolves to the shadowed global and should not
exist. Also caller() in a.cpp calls the global real() but gets no CALLS edge
to real.

check: shows CALLS C++:lam.cpp:function:lamcaller -> C++:lam.cpp:function:process
check: lacks CALLS C++:a.cpp:function:caller -> C++:a.cpp:function:real exact
