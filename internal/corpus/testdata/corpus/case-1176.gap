A spurious outer -> helper edge is recorded even though helper is only called
inside the nested load closure.

check: shows CALLS TypeScript:f.ts:function:outer -> TypeScript:f.ts:function:helper
