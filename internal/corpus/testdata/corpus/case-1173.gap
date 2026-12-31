tagged and generic call the imported function sql via tagged templates, but
only the plain call in ctl gets a CALLS edge to sql. tagged -> sql and generic
-> sql are missing.

check: lacks CALLS TypeScript:q.ts:function:tagged -> TypeScript:sql.ts:function:sql
check: lacks CALLS TypeScript:q.ts:function:generic -> TypeScript:sql.ts:function:sql
