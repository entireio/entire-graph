Symbols for `MN.runNode = (g, n) => ...`, `exports.exported = function...` and
`module.exports.other = ...` are missing, although `MN.helper` and
`MN.sub.deep` assigned in the same way are present. `caller` calls
`control()`, imported by destructured require from ns.js, but there is no
CALLS caller -> control (nor to MN.runNode / MN.sub.deep / Foo.prototype.bar);
only the IMPORTS edge exists.

check: lacks CALLS JavaScript:src/use.js:function:caller -> JavaScript:src/ns.js:function:control
