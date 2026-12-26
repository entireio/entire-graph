outer calls save() directly (line 5) but there is no CALLS edge outer -> save,
while a spurious outer -> helper edge is recorded even though helper is only
called inside the nested load closure.

check: lacks CALLS TypeScript:f.ts:function:outer -> TypeScript:f.ts:function:save
check: shows CALLS TypeScript:f.ts:function:outer -> TypeScript:f.ts:function:helper
