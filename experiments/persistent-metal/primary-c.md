# Full C and C++ header extraction

The Metal eligibility kernel now admits parentheses, semicolons, and aggregate
bodies. It still rejects common function bodies and line splices before
lexing. The token and candidate kernels identify complete directives, macro
and include tags, parameter pairs, aggregate names, typedefs and closing
braces. The Rust [header consumer](../../rust/graph-core/src/next/gpu/frontend/header.rs)
checks the complete token stream before publishing a file. It emits the
ordinary model records directly without running a CPU declaration parser on
accepted files.

* C and C++ accept literal includes, guarded object macros, simple
  function-like macros, undefinitions and paired conditional branches.
  Signatures retain the original line and comments. The first definition
  of each macro wins, as in the CPU supplement.
* C accepts extern declarations, forward declarations and ordinary function
  prototypes. Each prototype also produces the byte range needed by the
  call resolver to exclude declarations from apparent calls.
* The [aggregate consumer](../../rust/graph-core/src/next/gpu/frontend/header_aggregate.rs)
  handles simple named structures, unions, fields, enums and aliases.
  It uses matched delimiter indices to select each body and derives original
  source positions, field spellings, hashes and fingerprints from that span.

A complex declarator, missing terminator, ambiguous header, unmatched branch,
multiline replacement, grammar-sensitive construct or unsupported token
declines the entire file. The normal grammar then supplies declarations,
resolution metadata and diagnostics. The fast C scanner remains independent.

## Local differential check

The opt-in test reads a flat directory of .h, .c, .cpp, .cc and .hpp files.
Use unique filenames and preserve extensions. Every file that the full Metal
frontend accepts is separately sent to the reference grammar in this test.
The check compares the language, absence of diagnostics, ordered serialized
entities and native call exclusion ranges. It fails on zero accepted files.

```sh
export ENTIRE_GRAPH_GPU_C_FIXTURE=/path/to/flat/source/directory
export ENTIRE_GRAPH_NEXT=all ENTIRE_GRAPH_GPU=metal ENTIRE_GRAPH_GPU_TRACE=1
cargo test --manifest-path rust/graph-core/Cargo.toml --bin standalone-graph \
  --locked --offline 'next::gpu::frontend::header::tests' \
  -- --include-ignored --nocapture
```

The local sample came from Linux commit
`adc218676eef25575469234709c2d87185ca223a`. The selection used regular
100644 blobs in those five extensions, 1 to 131,072 bytes, excluding
backslash-LF and the common body openings caught by the Metal byte filter.
This yielded 14,922 files totaling 75,112,883 bytes. It measures declaration
parity on the selected set. The whole-repository comparison additionally
covers file discovery, IDs, relations and downstream diagnostics.

An optimized standalone Metal projection admitted 7,342 of the 14,922 files
and 31,251,404 source bytes. The admitted paths produced 423,858 entities.
For each path the multiset of kind, qualified name, signature, first line
and last line matched the repository's CPU full NDJSON snapshot.

| Kind | Accepted entities |
| --- | ---: |
| Macro | 411,503 |
| Field | 10,034 |
| Struct | 1,465 |
| Enum | 759 |
| Type | 93 |
| Union | 4 |

The differential check exposed details of the existing C grammar.
An alternative branch in `arch/arc/include/asm/tlbflush.h` is blanked for
prototype processing even though macro supplementation reads both branches.
A tab after `typedef` in the AtomISP `device_access.h` selects a different
name-recovery rule. The first case uses the same branch mask and the
second case falls back to the CPU. Conditionals with comments attached
directly to a branch keyword also fall back because the raw mask splits
its directive words on whitespace.

The CPU also blanks identifiers ending in `_INLINE` while masking annotations.
In `drivers/net/ipa/ipa_reg.h` the enum constant `IPA_CS_OFFLOAD_INLINE`
therefore triggers a diagnostic even though the visible declaration looks
valid. Those masked identifier patterns now trigger a grammar fallback
to preserve the warning.

The integrated debug test with the final fallback passed both focused
checks. All 7,342 accepted files and 423,858 entities matched the grammar
in order, including the serialized entity metadata and prototype exclusions.
No accepted file had a CPU diagnostic or dialect change. Running the CPU
oracle alongside Metal took 93.48 seconds in this debug test.
