outer calls the locally declared inner() and arrow() directly, but no CALLS
edges outer -> inner or outer -> arrow are emitted. Only the top-level ctl ->
top edge appears.

check: lacks CALLS TypeScript:n.ts:function:outer -> TypeScript:n.ts:function:inner
check: lacks CALLS TypeScript:n.ts:function:outer -> TypeScript:n.ts:function:arrow
