The interface methods Authority.inspect and Authority.redeem are not emitted
as symbols, although the interface properties are. The calls
authority.inspect(), deps.authority.redeem() and a.inspect() therefore have no
targets.

check: lacks symbol TypeScript:types.ts:method:Authority.inspect 
check: lacks symbol TypeScript:types.ts:method:Authority.redeem 
