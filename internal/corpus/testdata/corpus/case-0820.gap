In both top.js and lazy.js, `const { go } = require('./x')` is followed by a
call `go()`, and the IMPORTS edge to x.js is resolved. There is still no CALLS
edge from `ctl` or `f` to `x.js:go`. Correct output would have CALLS ctl -> go
and f -> go.

check: lacks CALLS JavaScript:top.js:function:ctl -> JavaScript:x.js:function:go
check: lacks CALLS JavaScript:lazy.js:function:f -> JavaScript:x.js:function:go
