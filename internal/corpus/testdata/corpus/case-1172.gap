count, cond and plain call sql through tagged templates (sql`...` and
sql<number>`...`), but no CALLS edges to sql are emitted for any of them. A
tagged template is a call to the imported function sql.

check: lacks CALLS TypeScript:q.ts:function:count -> TypeScript:sql.ts:function:sql
check: lacks CALLS TypeScript:ctl.ts:function:plain -> TypeScript:sql.ts:function:sql
