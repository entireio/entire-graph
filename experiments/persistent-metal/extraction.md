# Metal source extraction on the family engine

The [inventory scheduler](../../rust/graph-core/src/next/inventory.rs) starts Metal pipeline compilation alongside the declaration parsers. It submits eligible decoded source after declaration recovery, including any source changes by the language backend. Each request owns its staging buffers, reuses them across batches, and drops them before the workspace link. The Metal device, queue and pipeline can survive multiple requests in one process.

[The extraction adapter](../../rust/graph-core/src/next/gpu/extract.rs) considers uncached C, C++, Go, JavaScript and TypeScript files. It skips empty, rejected and oversized inputs. Automatic selection uses aggregate eligible bytes. Batches hold at most 16 MiB of source and 8,192 eligible files. [The host](../../rust/graph-core/src/next/gpu/extract.mm) uses shared storage on unified memory and copies the packed source to private storage on discrete GPUs.

## What runs on Metal

[The shader](../../rust/graph-core/src/next/gpu/source.metal) uses one threadgroup per 4 KiB tile. Every tile references an individual file and the scan may finish tokens across tile boundaries within that file.

* C and C++ produce module spans for the existing line-oriented include rules. [Import collection](../../rust/graph-core/src/next/link/imports.rs) inserts these names in the same set consumed by the CPU resolver.
* Go produces import and alias spans plus group boundaries. Rust sorts events by source offset, applies group state and calls [the same binding code](../../rust/graph-core/src/next/lang/go/import_scan.rs) for both backends.
* JavaScript and TypeScript produce conservative keyword flags. [The script reader](../../rust/graph-core/src/next/lang/javascript/import_scan.rs) skips applicable regular expressions only when a required literal is absent. Positive candidates still require normal parsing. Existing semantic facts from the declaration tree are always consumed.

The trace counts accepted GPU results by file. The consumption counter measures individual CPU scans that were replaced or skipped. One script can skip multiple passes. Dialect projections, transformed views and replacement-decoded strings fail the original-slice check. Files with ambiguous token boundaries, overlong lines, dense imports exceeding their result slots or an unsupported Go sequence fall back individually. A failed Metal call falls back for the entire batch. No parser diagnostics or symbol IDs are suppressed. The Tree-sitter declaration and recovery passes remain on the CPU.

## Focused validation

Run the binary test `metal_extract_imports_and_fallback` on a Metal Mac. It covers aliases, multiline groups, script markers crossing a tile boundary, different source views, Unicode whitespace, long lines, result overflow and arena reuse.

During development on the Radeon Pro W5700X, a separate local probe compared returned spans or keyword bits against line-regex and literal references. A seeded sample of raw nonempty blobs below 500,000 bytes from the [three fixed trees](impact/fixtures/) produced the following observations. Probe timings cover the second native call per input, including staging and synchronization. The sample omits inventory selection, Rust-side decoding, alias binding, command startup and device compilation. Use whole-snapshot comparisons to evaluate end-to-end performance and accuracy.

| Source | Files sampled | Accepted | Input MB | Native ms |
|---|---:|---:|---:|---:|
| Linux .c and .h | 998 | 997 | 15.008 | 5.06 |
| Kubernetes .go | 999 | 992 | 8.339 | 3.55 |
| Angular .ts and .js | 1,000 | 1,000 | 5.357 | 2.85 |

No accepted result disagreed in that sample. A separate 73,842-case stress probe covered malformed lines, aliases, comments, Unicode whitespace, embedded NUL, split literals and lengths around 1,024, 4,096 and 65,536 bytes. The 37,118 accepted cases matched the reference. The remaining cases exercised conservative fallback. These development probes supplement the checked-in binary regression.

## Further work

[Voetter's parallel lexer](https://theses.liacs.nl/pdf/2020-2021-VoetterRobin.pdf#page=23) composes state transitions with a prefix scan. [Pareas](https://github.com/Snektron/pareas) demonstrates generated lexer and parser tables. A next experiment for richer lexical work would summarize comment and string transitions per tile, scan the summaries independently per file, then emit sparse candidate spans. Compare host transfer and full index time against the current CPU lexical reader. The dialect-specific recovery rules and diagnostics must survive any expansion.
