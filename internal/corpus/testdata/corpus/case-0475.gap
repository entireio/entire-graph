ToolEvent.h contains only the prototype `void helper_c(void);`, but the output
records CALLS file:ToolEvent.h -> ToolEvent.m:function:helper_c. A function
declaration is treated as a call. The edge should not exist. The actual
callers, top and ToolEvent.fire, are already recorded.

check: shows CALLS file:ToolEvent.h -> Objective-C:ToolEvent.m:function:helper_c
