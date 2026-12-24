direct.js does `const SourceCode = require('./source')` and createDirect()
does `new SourceCode()`, with the IMPORTS edge resolved, but there is no
CONSTRUCTS edge from createDirect to source.js class SourceCode. The same is
true for consumer.js create() through the index.js re-export. Correct output
would include CONSTRUCTS edges for both.

check: lacks CONSTRUCTS JavaScript:direct.js:function:createDirect -> JavaScript:source.js:class:SourceCode
check: lacks CONSTRUCTS JavaScript:consumer.js:function:create -> JavaScript:source.js:class:SourceCode
