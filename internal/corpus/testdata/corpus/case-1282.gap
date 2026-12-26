User.cpp includes Helper.h and calls AHelper::FindNearest(W), which is
declared in Helper.h and defined in Helper.cpp, but no CALLS edge is emitted
from UseIt to any FindNearest symbol. The out-of-class definition is also
emitted as a free function FindNearest rather than a method of AHelper.
Correct output would resolve UseIt -> AHelper::FindNearest.

check: lacks CALLS C++:User.cpp:function:UseIt -> C++:Helper.h:method:AHelper.FindNearest#sig:281ed2318cf4fdd8
check: shows symbol C++:Helper.cpp:function:FindNearest 2-5
