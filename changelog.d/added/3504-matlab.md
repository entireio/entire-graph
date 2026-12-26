MATLAB files are parsed with the Rust engine: functions with their local and
nested functions, `classdef` classes with their properties and methods, and
scripts. Calls bind within a file and across files only where MATLAB's lookup
leaves one answer (a nested, local, private, package or path function, a
method of the caller's own object or a read class), and `classdef A < B` gives
`EXTENDS` and `INHERITS` to a parent that was read. `capabilities` lists
MATLAB as semantic. The MATLAB identity revision starts at 1, so cached MATLAB
records are rebuilt.
