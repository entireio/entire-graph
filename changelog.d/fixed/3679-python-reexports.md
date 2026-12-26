Python calls, class construction and constant reads follow re-exports through
local modules, including aliases, relative imports and wildcard exports.
Missing names and import cycles no longer produce external calls. Graph also
indexes uppercase module assignments with non-call values as variable symbols
and records reads of these constants, including reads in the defining file.
