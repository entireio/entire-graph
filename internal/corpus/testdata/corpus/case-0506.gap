service.h declares only Run() and Count() without bodies, but the output has
CALLS Service.Count -> service.cpp Run and CALLS Service.Run -> service.cpp
Count. These declarations contain no calls, so both edges are bogus and should
be absent.

check: shows CALLS C++:service.h:method:Service.Count#sig:3cf77996094fcccb -> C++:service.cpp:function:Run
check: shows CALLS C++:service.h:method:Service.Run#sig:ac3584044d4382b4 -> C++:service.cpp:function:Count
