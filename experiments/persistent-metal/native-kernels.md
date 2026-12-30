# Cooperative source parsing on Metal

[The Metal kernels](../../rust/graph-core/src/next/gpu/frontend.metal) operate on the family engine’s decoded bytes. [The host](../../rust/graph-core/src/next/gpu/frontend.mm) submits bounded batches. Each file has a separate source range, token arena and result header. The [eligibility and readback kernels](../../rust/graph-core/src/next/gpu/readback.metal) can conservatively decline input before parsing or transfer only live token records after parsing.

## Lexical state and nesting

One 128-lane group processes a file. Each lane owns the physical lines starting in a 128-byte interval. A long line remains intact, even when it crosses a group iteration. For each possible starting context the lane calculates an ending context, token count and net nesting change. Contexts distinguish ordinary source, a block comment and a backtick string. An unsupported state propagates only if the actual prefix reaches it.

The first lane walks up to 128 summaries to assign each shard its input state and disjoint output range. All lanes then tokenize in parallel. The opener of a spanning comment or string owns the complete token. The lexical model follows the prefix-composition idea in [Voetter’s parallel lexer](https://theses.liacs.nl/pdf/2020-2021-VoetterRobin.pdf#page=23), restricting transitions to line boundaries so each lane considers at most three input states.

An unmatched opening delimiter stores its parent in the temporary mate field. A local closing delimiter replaces that link with the actual partner in both directions. The group reconciles only unmatched delimiters across lanes. This avoids a fixed-size per-lane nesting stack. Empty spans and padding lanes have identity transitions. Unterminated literals, mismatched delimiters, unsupported syntax and files over 128 KiB decline the entire file.

A second 128-lane group classifies declaration candidates using source spans, lexical context, nesting and paired delimiters. It handles C-family tagged types and callable candidates, Go function and method names including receivers, grouped declaration candidates, and JavaScript/TypeScript named functions, types and variables. These tags are syntactic candidates. The Rust language adapters check their narrower semantic contracts before using them. A method invocation can look like a C callable declaration and a grouped Go candidate can be a local identifier. The fallback path remains necessary.

## Direct development comparison

The initial Metal baseline assigned one lane per file for lexical analysis, then 128 lanes per file for candidate tagging. The cooperative version keeps the same token ABI. A fixed-seed sample of up to 1,000 raw blobs per tree included nonempty files up to 128 KiB. The probe used the Radeon Pro W5700X and the three source trees identified in [the original benchmarks](impact/fixtures/). Raw structural mode bypassed the language eligibility prefilter. A small input warmed both pipelines before two paired observations. The following times sum host submission through synchronized readback per batch, including packing and device transfer. They exclude Git, CPU adapter checks, resolution and CLI output.

| Tree | Sampled | Structural success | Bytes | One lane, ms | Cooperative, ms |
|---|---:|---:|---:|---:|---:|
| Linux C and headers | 986 | 751 | 12,856,718 | 534.2 / 529.5 | 66.4 / 60.3 |
| Kubernetes Go | 996 | 994 | 7,512,941 | 294.1 / 293.7 | 35.0 / 35.6 |
| Angular JS and TS | 997 | 652 | 4,743,664 | 115.6 / 114.7 | 28.0 / 29.7 |

The probe compared every header and initialized token byte, including spans, kinds, tags, mate indices and rejection status. All 2,979 real files, 6,000 generated malformed inputs and 80 boundary cases matched the initial GPU lexer. A separate mixed-file check covered 5,000 nested pairs, grouped methods, header directives, strings and comments, mismatched brackets and the file size limit. These are development measurements. The Rust adapter can reject additional files and the full engine still needs independent CPU comparison.
