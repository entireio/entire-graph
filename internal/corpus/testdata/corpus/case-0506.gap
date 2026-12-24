service.h declares only Run() and Count() without bodies, but the output has
CALLS Service.Count -> service.cpp Run and CALLS Service.Run -> service.cpp
Count. These declarations contain no calls, so both edges are bogus and should
be absent.
