Symbols for `MN.runNode = (g, n) => ...`, `exports.exported = function...` and
`module.exports.other = ...` are missing, although `MN.helper` and
`MN.sub.deep` assigned in the same way are present, so no call can target them.

check: lacks symbol JavaScript:src/ns.js:method:MN.runNode
