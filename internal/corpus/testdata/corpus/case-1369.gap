Calls to nested local functions are missing in all three languages. Outer
calls inner(1) in a.ts, outer calls inner(1) in b.py, and Outer2 calls
inner2(1) and inner3(2) in c.js, yet no CALLS edges to those nested symbols
appear. Only Other -> top is emitted. Correct output would add the four
enclosing-function -> nested-function CALLS edges.
