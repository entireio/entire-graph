CommonJS destructured requires do not produce call edges. In req/app/main2.js,
req2/app/main2.js, req2/app/main3.js, req3/app/main2.js and ts/app/main2.js,
`const { used } = require('../lib/arr')` followed by used(1) yields no CALLS
to the used function in the matching arr file. Only `arr.other(2)` and ESM
imports resolve. Correct output would link each runjs to used.

check: lacks CALLS JavaScript:req/app/main2.js:function:runjs -> JavaScript:req/lib/arr.js:function:used
check: lacks CALLS JavaScript:req2/app/main2.js:function:runjs -> JavaScript:req2/lib/arr.js:function:used
check: lacks CALLS JavaScript:req2/app/main3.js:function:runjs3 -> JavaScript:req2/lib/arr.js:function:used
