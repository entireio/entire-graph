In nested.h the bodies of Inner::Method and Outer::om are empty, yet the
output has CALLS Inner.Method -> Outer.om and CALLS Outer.om -> Inner.Method.
No call exists in the source, so both CALLS edges should be absent.

check: shows CALLS C++:nested.h:method:Inner.Method -> C++:nested.h:method:Outer.om
check: shows CALLS C++:nested.h:method:Outer.om -> C++:nested.h:method:Inner.Method
