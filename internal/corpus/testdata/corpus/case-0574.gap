main.cpp calls util::greet(), yet the output creates CALLS run -> both
util::greet and other::greet definitions; the other::greet edge is wrong.
CALLS from file:util.h to both greet definitions are also bogus because util.h
only declares greet() and makes no call.

check: shows CALLS C++:main.cpp:function:run -> C++:util.cpp:function:greet#sig:dfc0d014449def75#2
check: shows CALLS file:util.h -> C++:util.cpp:function:greet#sig:dfc0d014449def75#2
