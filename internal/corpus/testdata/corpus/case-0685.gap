Valid C++ classes declared with export macros (`class MODULE_API Widget :
public BaseWidget`, `class MODULE_API FINAL Widget3 final : ...`, `struct
EXPORT S`) are recorded as bogus symbols: `function:BaseWidget#sig...` and
`function:S`, plus fake classes named `MODULE_API`. The real classes Widget,
Widget3 and S are missing, and no EXTENDS edges to BaseWidget exist for Widget
and Widget3. Correct output would show class Widget and class Widget3
extending BaseWidget, with the methods draw and draw3 as members.

check: shows symbol C++:w.h:function:S 8-8
check: lacks symbol C++:w.h:class:Widget 
check: lacks EXTENDS C++:w.h:class:Widget -> C++:w.h:class:BaseWidget
