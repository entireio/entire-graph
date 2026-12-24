b.cc's time_point uses std::chrono::seconds and std::string, which are
external std types. The output resolves them to the anonymous-namespace alias
seconds and class string in a.cc (PARAM_TYPE, RETURNS_TYPE, USES_TYPE ->
a.cc:type:seconds, USES_TYPE -> a.cc:class:string). Qualified std:: names
should not bind to unrelated local symbols.

check: shows PARAM_TYPE C++:b.cc:function:time_point -> C++:a.cc:type:seconds
check: shows RETURNS_TYPE C++:b.cc:function:time_point -> C++:a.cc:type:seconds
check: shows USES_TYPE C++:b.cc:function:time_point -> C++:a.cc:class:string
