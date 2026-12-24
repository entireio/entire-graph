Animal.h only declares the prototype `void helper(void);` at file scope. The
output emits CALLS file:Animal.h -> Animal.m:function:helper, treating a
declaration as a call. A prototype is not a call, so this edge should not
exist. The real call is main -> helper, which is present.

check: shows CALLS file:Animal.h -> Objective-C:Animal.m:function:helper
