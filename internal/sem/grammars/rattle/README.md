# Rattle and embedded AnTT

Run `go run ./cmd/grammar-refresh -lang rattle` at the repository root
with Node.js and npx on PATH. The refresh tool runs the tree-sitter CLI
pinned in `grammars.json` through npx. Both parsers build from local
sources with ABI 14 for the pinned runtime. No generator,
network or Node.js installation is needed when using Graph.

The Rattle extension and scanner are based on kaarneio/tree-sitter-rattle
8f96223b3b24729773ae17ab17fccfa969489831 (MIT). The base grammar under
`source/vendor` is tree-sitter-rust v0.24.2 at
77a3747266f4d621d0757825e6b11edcbf991ca5, the Rust pin in `grammars.json`.
The `rattle` and `rattle/antt` manifest entries pin both sources and the
generator. When changing the Rust pin, replace the base grammar and update
`rust_revision` and `rust_grammar_sha256` (SHA-256 of LF-normalized bytes).
The Rattle scanner includes the generated parser in the same translation
unit to use its exact Unicode identifier ranges. On refresh, verify that
`sym_identifier_character_set_1` and `sym_identifier_character_set_3` still
denote identifier start and continuation respectively. Check inherited
node fields and rerun the dialect parity and contextual lookahead tests.

The second parser reads only the contents of an AnTT span. Its grammar,
word table and scanner come from anthropics/rattle
3237c1496bb7566637d2bacf51c67d8c984d4e56, under
`antt/editors/tree-sitter` and `antt/tools/words` (Apache-2.0). The local
grammar loads the adjacent word table, which retains only the fields the
grammar reads. The license and notice accompany the parser.

For a local source audit, set `RATTLE_CHECKOUT` to a temporary upstream
checkout and run the ignored Rust test `audit_upstream_dialect`. The test
reads tracked files, reports syntax diagnostics by path, and compares the
plain Rust dialect cases with the Rust extractor and resolver.
