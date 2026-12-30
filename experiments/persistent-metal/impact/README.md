# Persistent graph queries on Metal

The [whole snapshot experiment](resident/) measures capacity and filtered queries over every recorded node and relation. The experiments below compare CPU and GPU execution for a smaller, file-level dependency graph extracted from the same source trees. All measurements used macOS on a Xeon W-3245 with a discrete Radeon Pro W5700X. No engine or CLI behavior changes.

## Where Metal helped

The most promising workload was a large batch of highly connected roots. For the 32 Linux files with the most incoming dependencies, eight hops reached 860,052 distinct file/root pairs. The best of four CPU implementations took 3.760 ms and Metal took 0.403 ms (9.32×). At 4,096 such roots, splitting the work by estimated fan-out took 1.475 ms, versus 15.665 ms for the best CPU path and 10.041 ms on the GPU alone. Only 448 roots went to Metal. These are stress tests.

For actual changes between release candidates and releases, CPU traversal won at both depths on all three repositories. Eight-hop median wall times in milliseconds follow. These queries use the final graph with changed paths as seeds. They do not simulate editing or rebuilding that graph.

| Release | Changed paths in graph | Best CPU | Metal | Hybrid |
|---|---:|---:|---:|---:|
| [Angular 19.0.0](https://github.com/angular/angular/compare/19.0.0-rc.3...19.0.0) | 24/28 | 0.031 | 0.204 | 0.044 |
| [Kubernetes v1.32.0](https://github.com/kubernetes/kubernetes/compare/v1.32.0-rc.2...v1.32.0) | 37/38 | 0.201 | 0.223 | 0.390 |
| [Linux v6.12](https://github.com/torvalds/linux/compare/v6.12-rc7...v6.12) | 206/223 | 0.608 | 0.982 | 0.615 |

* [Traversal results](results/wide/summary.md) and [repeat](results/repeat/wide.md). Metal won 14 of 54 configurations in each run. The hybrid heuristic sent 18 Kubernetes release roots to Metal, making this case slower. A threshold tuned on large batches can misroute small jobs.
* [One lane per row and word](results/serial/summary.md) and [repeat](results/repeat/serial.md). Sharing rows above 64 arcs across a threadgroup reduced GPU time for 512 high-degree Kubernetes roots at eight hops from 1.524 to 0.357 ms.
* [Cached results](results/cached/summary.md) and [repeat](results/repeat/cached.md). Precomputing reachability on both sides left only one repeatable GPU win among 24 cases. For 2,048 roots sampled from the 4,096 highest-degree Linux files at eight hops, Metal took 0.427 ms versus 0.943 ms CPU (repeat 0.432 vs 0.993 ms). The 512-root result changed winner between runs. Reuse costs memory and needs invalidation on edits.

## Workload and verification

The source tree IDs match the original Rust benchmark in `7a558648:bench/rust-standalone/trials-corrected.json`. The Kubernetes archive includes export substitutions, so verify the tree instead of assuming a tag checkout matches it. The current Rust companion ran with `ENTIRE_GRAPH_NEXT=all` and `--profile fast`. The [fixture manifests](fixtures/) record snapshot body hashes, tree IDs, file and symbol counts, partial failures and selected relation counts. This measures the current engine's output on those inputs. Existing partial failures remain in the input, including 283 on Linux.

[pack.py](pack.py) maps symbol endpoints to their files, drops external endpoints and same-file pairs, and deduplicates cross-file dependencies. The retained types here were imports, calls and constructions. The result is 19,115 Angular, 70,106 Kubernetes and 338,310 Linux directed arcs. For each file, count how many distinct selected roots it can reach within two or eight edges, including itself. This is a bounded dependency query inspired by [iBFS](https://www2.seas.gwu.edu/~howie/publications/iBFS-SIGMOD16.pdf). It omits CLI impact ranking, parsing, resolution, disk access, change detection and index maintenance.

[reach.mm](reach.mm) tests sparse reverse BFS, 64-bit frontier propagation, packed propagation, a CPU split, a CPU/GPU split and [Metal propagation](reach.metal). Up to four CPU workers participate. The GPU retains the graph, seeds a bit per root, propagates masks and reduces to counts in one command buffer. The Linux wide run reports 1.65 MB of adjacency and 76.39 MB of scratch space for batches up to 4,096. Timings include query submission, synchronization and result collection. Setup and initial transfer are separate. Each table row uses 11 samples after one warmup.

[select.mm](select.mm) and [select.metal](select.metal) compare cached CPU posting lists and bitsets against a GPU bit matrix over the same 4,096 candidates. Each batch samples a subset. Medians use 21 samples after warmup. The corresponding .init files record construction cost and sizes. The two runs together checked 3,648 batches including warmups against CPU reference counts. This validates agreement for these inputs, without asserting the original parser found every dependency.

## Reproduce

Run `bash reproduce.sh` here on a Metal Mac with the Xcode command line tools and Python 3. It uses only the checked-in compressed integer graphs and release root IDs, checks hashes, runs all variants and prints a temporary output path. To rebuild an integer graph from a matching Rust snapshot use `python3 pack.py input.ndjson output.csr`. The [whole snapshot probe](resident/) needs the original snapshots separately.

## What carries over from gpucc

[gpucc's architecture](https://github.com/kklemon/gpucc/blob/master/docs/architecture.md) deduplicates includes, transfers a shared source image and carries data through preprocessing, lexical analysis, parsing, IR generation and code generation on the GPU. [The daemon](https://github.com/kklemon/gpucc/blob/master/docs/daemon.md) also amortizes initialization and header work. The [reported Linux 6.12.6 SMP benchmark](https://github.com/kklemon/gpucc/blob/master/docs/benchmarks.md) compiled 1,648 C translation units across three waves on an RTX 3090. Cold time was 1.10 s and warm time was 0.567 s. GCC with 32 jobs and -O2 took 27.60 s. The 1.94× warm improvement explains only part of the difference. FFmpeg shows a large difference even against GCC -O0 (0.426 s cold and 0.215 s warm versus 7.49 s).

The GPU compiler, optimization work, target hardware and scope differ. The [harness](https://github.com/kklemon/gpucc/blob/master/scripts/bench.py#L196-L268) selects the best GPU wall time and can reuse previous CPU measurements. These are the authors' results, not local reproductions or a speedup estimate for graph indexing.

The analogous experiment for Graph would batch source through tokenization, scope detection, declaration extraction and candidate filtering before collecting compact facts. Preserve unsupported constructs on the CPU and check exact symbol and relation output including diagnostics. Measure input preparation, transfers and the entire index operation. Retaining a completed graph can help subsequent queries but cannot speed the parsing and binding that already produced it.
