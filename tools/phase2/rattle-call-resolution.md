# Rattle call resolution and Tree-sitter parent lookups

The Rattle syntax walk now keeps the enclosing function and its ancestors
for the duration of a call. Named receivers, reference receivers and prelude
calls can share that information. A nested function starts its own context.
Closures, constants and statics block receiver lookup through an outer
function. Macros also block prelude lookup. Export tracking remains separate.

## Rattle benchmark

The input was [anthropics/rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56),
with 7,626 Rattle files among 12,265 files. Main was d41e0f0c9.
The prior branch rows are the [earlier measurements](main-vs-rust-opt.md)
of a720bd07c. The fixed build includes the same engine changes plus this
optimization. The intervening commits only changed benchmark reports.

| Profile | Build | Wall time (s) | CPU time (s) | Peak RSS (MiB) | Symbols | Relations | Partial failures |
|---|---|---:|---:|---:|---:|---:|---:|
| Fast | Main | 32.08 | 66.48 | 490.2 | 236,818 | 622,193 | 30 |
| Fast | Prior branch | 35.75 | 80.54 | 530.7 | 236,827 | 622,233 | 30 |
| Fast | With fix | 34.03 | 79.65 | 542.0 | 236,827 | 622,233 | 30 |
| Full | Main | 162.65 | 221.74 | 833.5 | 236,893 | 1,228,085 | 35 |
| Full | Prior branch | 105.70 | 207.07 | 867.3 | 236,902 | 1,241,935 | 35 |
| Full | With fix | 101.12 | 201.43 | 879.5 | 236,902 | 1,241,935 | 35 |

Fast mode took 4.8% less time than the earlier branch run and 6.1% more
than main. Full mode took 4.3% less time than the earlier branch run and
37.8% less than main. Peak RSS was higher than main in both modes.

The main and fixed runs used separate, serial release processes on the
same Intel Xeon W-3245 Mac with the same input tree and no persistent graph
cache, sidecar or tracing. Main ran first in fast mode and second in full
mode. Main used its default route. The branch used ENTIRE_GRAPH_NEXT=all.
Wall time includes output to a regular file. Each row is one observation.

Both complete ordered output streams matched the prior branch byte for
byte, including evidence, diagnostics and summaries. The comparison
covered 396,487,919 bytes in fast mode and 820,322,242 bytes in full mode.
It checks preservation of prior output. Existing partial failures remain.

## Profile and remaining work

Separate 5 ms macOS samples of the main thread in fast mode put
ts_node_parent in 694 of 6,596 samples before and 39 of 5,612 after.
The 651 previous samples directly under the two receiver call handlers
fell to zero. All 39 remaining samples came from declarations and module
indexing. The approximate interval between the first emitted relation
and the first DEFINES record fell from 22.91 to 19.06 seconds in those
profiled runs. Main took 15.42 seconds over that interval. These output
boundaries include multiple activities, including Rattle syntax parsing,
scope processing and the branch's additional reference analysis.

## Other languages

A separate diagnostic build counted Tree-sitter parent lookups across
the new Rust engine. Each profile ran on six files per language from the
[66 pinned repositories](main-vs-rust-opt.csv). For each extension group
we took the four largest eligible files of at most 32 KiB plus files near
the one-third and halfway positions in descending size order. We flattened
paths and preserved source bytes. This exercises local syntax, with limited
coverage of cross-file resolution. The table lists languages with observed
lookups. An empty trace on a small sample cannot exclude other paths.

A repeat is a further lookup with the same tree pointer, node pointer,
byte offset and parent pointer in one process. Pointer reuse between
trees can inflate counts. Shared ancestors and separate passes also count.
These counts help prioritize profiling. They do not measure end-to-end regressions.

| Language | Files sampled | Fast lookups | Fast repeats | Full lookups | Full repeats |
|---|---:|---:|---:|---:|---:|
| OCaml | 6 | 3,316 | 1,862 | 3,961 | 2,552 |
| Rattle | 6 | 1,942 | 1,675 | 2,017 | 1,691 |
| C++ | 6 | 1,810 | 736 | 1,869 | 754 |
| Python | 6 | 575 | 284 | 575 | 284 |
| Clojure | 6 | 383 | 197 | 383 | 197 |
| ClojureScript | 6 | 296 | 151 | 296 | 151 |
| Rust | 6 | 0 | 0 | 301 | 117 |
| Dart | 6 | 117 | 51 | 117 | 51 |
| Go | 6 | 334 | 33 | 334 | 33 |
| Java | 6 | 76 | 24 | 76 | 24 |
| Vue | 6 | 23 | 11 | 23 | 11 |
| Kotlin | 6 | 543 | 2 | 543 | 2 |
| Svelte | 6 | 284 | 1 | 284 | 1 |
| JavaScript | 6 | 65 | 0 | 65 | 0 |
| TypeScript | 6 | 96 | 0 | 96 | 0 |
| Astro | 6 | 11 | 0 | 11 | 0 |
| EJS | 6 | 20 | 0 | 20 | 0 |
| Swift | 6 | 694 | 0 | 694 | 0 |
| HCL | 6 | 739 | 0 | 739 | 0 |

### Follow-up traces

We traced six complete repositories in fast mode. These counts cover
all languages in each repository. The instrumented build and its timings
were kept separate from the release benchmarks.

| Project | Parent lookups | Repeats | Main sites to inspect |
|---|---:|---:|---|
| ocaml/dune | 203,040 | 115,363 | OCaml binding patterns, declaration parents and module owners |
| fmtlib/fmt | 58,279 | 31,695 | C++ parameter owners, templates and namespace linkage |
| clojure/clojure | 7,407 | 3,842 | Clojure data and quoted-form ancestry |
| felangel/bloc | 4,920 | 2,024 | Dart declaration classification and local functions |
| pallets/flask | 3,050 | 1,444 | Python decorator spans and test markers |
| reagent-project/reagent | 1,954 | 913 | ClojureScript data and quoted-form ancestry |

OCaml and C++ are the strongest leads. In OCaml, pattern and declaration
walks both ask for value-definition parents. In C++, parameters climb
to their enclosing declaration and linkage walks independently recover
owners. Clojure and ClojureScript also walk ancestors. Python and Dart
usually repeat immediate-parent checks. Rust field ownership showed
repeats in full mode only in this sample. None of these counts establishes
the same wall-time impact as Rattle.
