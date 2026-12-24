Generator function declarations are missing from symbols: gen and priv and
agen in gen.ts and jgen in gen.js (only helper, useGen, jhelper and juse
appear). Consequently useGen -> gen, juse -> jgen and the calls from priv and
jgen to helper/jhelper are absent; the file-level CALLS edges stand in for
them.

check: lacks symbol TypeScript:src/gen.ts:function:gen 
check: lacks symbol TypeScript:src/gen.ts:function:priv 
check: lacks symbol JavaScript:src/gen.js:function:jgen 
