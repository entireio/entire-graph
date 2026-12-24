src/page.ts has no imports, yet CALLS render -> util.ts parseInt and fetch
bind the global builtins parseInt and fetch to unrelated same-named functions,
while String and Number are correctly not bound. The parseInt and fetch edges
should be absent for consistency.

check: shows CALLS TypeScript:src/page.ts:function:render -> TypeScript:src/util.ts:function:parseInt
check: shows CALLS TypeScript:src/page.ts:function:render -> TypeScript:src/util.ts:function:fetch
