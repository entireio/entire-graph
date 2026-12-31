Calls to nested local functions are missing in all three languages. Outer
calls inner(1) in a.ts, outer calls inner(1) in b.py, and Outer2 calls
inner2(1) and inner3(2) in c.js, yet no CALLS edges to those nested symbols
appear. Only Other -> top is emitted. Correct output would add the four
enclosing-function -> nested-function CALLS edges.

check: lacks CALLS TypeScript:a.ts:function:Outer -> TypeScript:a.ts:function:inner
check: lacks CALLS Python:b.py:function:outer -> Python:b.py:function:inner
check: lacks CALLS JavaScript:c.js:function:Outer2 -> JavaScript:c.js:function:inner2
