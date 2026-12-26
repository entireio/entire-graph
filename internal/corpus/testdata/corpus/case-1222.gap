`import { fetchIt } from './api'` is emitted as IMPORTS file:main.ts ->
external:import:./api although api.d.ts is in the fixture and declares
fetchIt. run() calls fetchIt() but there is no CALLS edge to the api.d.ts
function symbol. Correct output would resolve the import to file:api.d.ts and
emit CALLS run -> fetchIt.

check: shows IMPORTS file:main.ts -> external:import:./api
check: lacks CALLS TypeScript:main.ts:function:run -> TypeScript:api.d.ts:function:fetchIt
