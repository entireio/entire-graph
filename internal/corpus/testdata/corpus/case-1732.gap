The edge CALLS file:ui/text.hpp -> text_size is emitted for a function
prototype declaration, not a call. A declaration is not a call, and
ui/text.hpp contains no call expression. The edge should not exist.

check: shows CALLS file:ui/text.hpp -> C++:ui/text.cpp:function:text_size
