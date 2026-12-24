consumer.js destructures `const { SourceCode, mk } = require('./source')`,
then calls mk() and does `new SourceCode()`. The IMPORTS edge to source.js is
resolved, but there is no CALLS create -> mk and no CONSTRUCTS create ->
SourceCode. Correct output would include both edges.

check: lacks CALLS JavaScript:consumer.js:function:create -> JavaScript:source.js:function:mk
check: lacks CONSTRUCTS JavaScript:consumer.js:function:create -> JavaScript:source.js:class:SourceCode
