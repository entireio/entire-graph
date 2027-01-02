# Local scanner changes

The build reads the pinned scanner sources, applies the changes here in
the build directory and compiles each copy against its own header. Both
extraction routes receive the same recovered tree. The build verifies the full
source digest before applying any edits, including the shared scanner header
in each TypeScript grammar. When refreshing a pin, compare the original
scanner with the generated `OUT_DIR/<name>_scanner.c`, review the splice
points and token tables, update the digests and run the boundary tests.

These changes apply to the Rust companion. The frozen Go rollback
(`ENTIRE_GRAPH_ENGINE=go`) and direct in-process Go parsers still use the
original Ruby, HCL and JavaScript family scanners. They remain affected
by the original delimiter and regex recovery problems.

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
leading spaces and checks terminators only at physical line starts. Empty
words end on a blank line, allowing indentation for `<<-` and `<<~`.
Only consumed bytes count as content when interpolation resumes.

For ambiguous plain quoted operands, the worker first parses shifts.
A syntax tree walk records scope boundaries, declarations and
receivers in source order. The worker decides shifts up to the first
command. If there is none, this tree is final. Otherwise replay
skips all scope and binding events inside scanned literal tokens. This
keeps a literal `end` from closing a real method or block, and a literal
parameter from shadowing a real binding. A quote in a body can hide later code
inside a provisional string. On the first unseen operand, replay parses
the remaining operands as shifts to discover their receivers and locals.
Only then is one final correction allowed. All passes share one native
timeout and watchdog. No pass searches ahead for each opener.

In the JavaScript, TypeScript and TSX grammars, a failed character class
used to rewind to the opening bracket and retry an array expression in
error recovery. A long line could be scanned again from each bracket.
The scanner skips the all-tokens recovery state. In a regex it follows
escapes and classes up to the closing slash or a line terminator. For an
unclosed class it remembers the failed interval and leaves the first
unescaped statement separator and the missing slash for the parser.
Closed classes still take the generated grammar path.

The library test `regex_recovery_work_is_linear` checks parser actions and
lexer operations at two sizes in CI. Run the integration target
`scanner_boundaries` for both routes. On an
idle machine, `python3 scripts/check-regex-growth.py ./standalone-graph`
checks CPU and peak resident memory for two sizes of each malformed input.
