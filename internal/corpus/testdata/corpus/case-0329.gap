dispatch() calls ops.submit(n) on the namespace import, and the CALLS edge
correctly targets ops.ts submit. But the DATA_FLOWS edge from
main.ts:function:dispatch points at the shadowing local
main.ts:function:submit, which dispatch never calls. Correct output would not
link dispatch to the local submit.

check: shows DATA_FLOWS TypeScript:main.ts:function:dispatch -> TypeScript:main.ts:function:submit
