gen.ts has `export function* gen()` and the call useGen -> gen(), but there is
no symbol for gen and no CALLS useGen -> gen edge. Only the generator
expression h is emitted. A generator function declaration should be a function
symbol and the call should resolve.

check: lacks symbol TypeScript:src/gen.ts:function:gen 
check: lacks CALLS TypeScript:src/gen.ts:function:useGen -> TypeScript:src/gen.ts:function:gen
