main.cjs does `const { helper } = require('./util.cjs')` and boot() calls
helper(), and the IMPORTS edge main.cjs -> util.cjs is resolved. There is no
CALLS edge from boot to util.cjs function helper. Correct output would include
CALLS boot -> helper through the destructured require.

check: lacks CALLS JavaScript:main.cjs:function:boot -> JavaScript:util.cjs:function:helper
