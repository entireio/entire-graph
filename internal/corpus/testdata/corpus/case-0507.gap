The header declarations produce edges that do not exist in source: CALLS
Base.svc_ (a field) -> Shared, CALLS Derived.Go -> Derived.Go2 and CALLS
Derived.Go2 -> svc.cpp Go. None of these declarations has a body or call. The
only real calls are Derived::Go in svc.cpp calling Shared() and svc_.Run(),
and viaAlias calling Run.

check: shows CALLS C++:svc.h:field:Base.svc_ -> C++:svc.cpp:function:Shared
check: shows CALLS C++:svc.h:method:Derived.Go#sig:4ee0aa0ed817051f -> C++:svc.h:method:Derived.Go2#sig:2e35d13636dcc126
check: shows CALLS C++:svc.h:method:Derived.Go2#sig:2e35d13636dcc126 -> C++:svc.cpp:function:Go
