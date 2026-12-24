use.js calls `arrow(obj)` and `decl(obj)` obtained via `const { arrow, decl }
= require('./utils')`, `normalizeType` via `require('./utils').normalizeType`,
and `utils.normalizeType(obj)` via a namespace require. No CALLS edges are
recorded from a, b, c or d, even though `decl` is a function symbol in
utils.js and the IMPORTS edge is resolved. At least `c -> utils.js:decl`
should be present.

check: lacks CALLS JavaScript:use.js:function:c -> JavaScript:utils.js:function:decl
