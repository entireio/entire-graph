Re-export chains through an imported-then-exported binding are not followed.
use.ts (import from './api', which re-exports from './bridge', which does
`import { value } from './base'; export { value };`) and use3.ts (import from
'./bridge') have no CALLS edges to base.ts value. Only the direct `export ...
from` case (use4) resolves; correct output would also resolve go -> value and
go3 -> value.

check: lacks CALLS TypeScript:use.ts:function:go -> TypeScript:base.ts:function:value
check: lacks CALLS TypeScript:use3.ts:function:go3 -> TypeScript:base.ts:function:value
