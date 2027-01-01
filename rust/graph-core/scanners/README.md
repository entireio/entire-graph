# Local scanner changes

The build reads the pinned scanner sources, applies the changes here in
the build directory and compiles each copy against its own header. Both
extraction routes receive the same recovered tree. When refreshing a pin,
review the splice points and run the scanner boundary tests.

Ruby previously stored the word size in one byte. With no open literal,
the state needs two counts, four fields and the word. At 256 characters
the restored length wrapped. The old space check counted only two fields,
so 1,019 bytes could exceed the 1,024-byte buffer. From 1,020 on the
scanner returned zero, losing the heredoc. A clean parse could then
include declarations from the string. Narrowing a character to plain
`char` also lost code points or changed their sign.

Ruby and HCL now keep immutable words in the scanner and serialize fixed
width indices. This relies on the parser worker creating a new parser for
each file and never reusing an old tree. Backtracking within the same parse
can still restore earlier indices. The word buffers use the parser's
allocation budget. HCL used to reject words longer than `CHAR_MAX` even
though its length field was wider.

Ruby queues sibling words before any suspended parent, retains required
leading spaces, and recognizes a quoted empty word on a blank line. A
quoted operand with no terminating line leaves the shift token available
for string appends.

In the JavaScript, TypeScript and TSX grammars, a failed character class
used to rewind to the opening bracket and retry an array expression in
error recovery. A long line could be scanned again from each bracket.
The external scanner now handles this failure in the regex pattern state.
It leaves the statement separator and the missing slash for the parser.
A closed class still takes the generated grammar path.

Run the integration target `scanner_boundaries` for both routes. On an
idle machine, `python3 scripts/check-regex-growth.py ./standalone-graph`
checks CPU and peak resident memory for two sizes of each malformed input.
