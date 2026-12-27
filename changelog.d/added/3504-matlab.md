MATLAB files are parsed with the Rust engine: functions with their local and
nested functions, `classdef` classes with their properties and methods, and
scripts. A `.m` file's language is decided for the repository first, from
strong listing evidence such as Xcode projects or MATLAB data files, then
for a folder, then by majority of files with strong content evidence; a
file with strong evidence for one language always keeps it, a `.h` file is
neutral, and the verdict is part of the file's cache key. Calls bind within a file and across files only where MATLAB's lookup leaves
one answer (a nested, local, private, package or path function, a method of
the caller's own object or a read class), and `classdef A < B` gives
`EXTENDS` and `INHERITS` to a parent that was read. `capabilities` lists
MATLAB as semantic. Objective-C stays the default: MATLAB needs positive
evidence with none for Objective-C in the deciding scope, and a file with a
decisive Objective-C marker is read as Objective-C under any verdict; no
Objective-C file is read differently. The MATLAB identity revision starts at
1, so cached MATLAB records are rebuilt.
