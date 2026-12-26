The macro invocations `FOR_EACH_ITEM(it) { ... }` and `BOOST_FOREACH(int x, v)
{ ... }` are recorded as function symbols named `it` and `BOOST_FOREACH`
nested in the enclosing function. Calls to work/work2 inside the loop body are
then attributed to these fake functions (`it -> work`) as well as to the real
caller. Correct output would have no such function symbols and attribute the
calls only to process_all and process2.

check: shows symbol C:a.c:function:it 5-5
check: shows CALLS C:a.c:function:it -> C:a.c:function:work
check: shows symbol C++:b.cpp:function:BOOST_FOREACH 5-5
