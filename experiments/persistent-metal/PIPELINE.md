# Local hardware-adaptive indexing experiment

The Rust family engine can run source parsing, selected extraction and resolution passes on Metal. See [the native frontend and its benchmarks](native-frontend.md) for the grammar coverage and CPU fallback rules. The [live pipeline](primary.md) indexes typed records directly, keeps packed edges in device memory and serves queries without an intermediate JSON parse. A separate stream adapter remains available for sorted stable keys. The command-line entry point below operates on a local committed Git tree. It creates no background process, performs no network calls and never modifies the input repository.

See [the earlier pre-frontend results](impact/resident/end-to-end.md), [incremental publication and retrieval](impact/resident/incremental.md), [stable ID queries](impact/resident/stable.md) and [the snapshot comparison paths](impact/resident/delta.md).

For the single-process path and private cache, use [the live build instructions](primary.md#run). The two-stage example below builds a durable generation and opens it separately.

## Build and query

Build with the repository's usual pinned Tree-sitter source and Cargo environment. For example, from the repository root with the Go module already in the local cache, run

```sh
export TREE_SITTER_DIR="$(go env GOMODCACHE)/github.com/smacker/go-tree-sitter@$(awk '/github.com\/smacker\/go-tree-sitter/ {print $2; exit}' go.mod)"
cargo build --release --locked --offline --manifest-path rust/graph-core/Cargo.toml \
  --bin standalone-graph --example resident_index --example resident_delta
cd experiments/persistent-metal/impact/resident
export ENTIRE_GRAPH_GPU=auto
bash project.sh build /path/to/git/repo /path/to/new-snapshot full
bash project.sh open /path/to/new-snapshot <<'REQUESTS'
count 0 1
4294967295 1 1
neighbors 0 0 out 4294967295
quit
REQUESTS
```

The first query counts vertices with at least one incoming and one outgoing edge. The second returns outgoing neighbors of vertex zero. See [the session protocol](impact/resident/incremental.md) for masks, generations and edits. Each session opens a specific immutable snapshot. Opening it again never silently refreshes the snapshot, and unpublished or incomplete builds cannot be opened. Use a new directory to capture another commit. Session edits are in-memory. Retain the NDJSON as the source of symbol IDs, evidence, diagnostics and original record order. Index ordinals are local to a particular snapshot.

To use stable IDs, set `GRAPH_KEEP_KEYS=1` before the build and run `python3 -B stable.py /path/to/new-snapshot --reserve 1024` from the resident directory. The reservation allows up to 1,024 additional IDs. Apply exact signed typed changes from a producer or compare two saved projections with `resident_delta --indexed BASE_DIR EDITED_DIR`. Use the numeric session for numeric patches and the stable ID adapter for JSON requests. The two interfaces own their own ID mappings.

The convenience launcher compiles a query executable at open time. For low startup latency, build it once using the commands in the session protocol and set `GRAPH_SESSION` to its absolute path. Keep the session running for repeated requests. `GRAPH_BINARY` and `GRAPH_PACK` can select alternate executables.

## Selection

The existing Go rollback and default Rust route are unchanged. Direct companion invocations must select `ENTIRE_GRAPH_NEXT=all` to use the family engine. The project launcher sets this automatically. `ENTIRE_GRAPH_GPU=cpu` disables acceleration. The default `auto` selects each workload independently. `metal` requests every eligible batch including small ones for comparison. A request cannot override unavailable hardware, allocation limits, unsupported inputs or correctness checks. Set `ENTIRE_GRAPH_NO_METAL=1` at Cargo build time for a portable CPU-only Rust build. The resident executable also builds as C++17 without Metal. Devices other than macOS Metal use the CPU path.

| Stage | Automatic threshold | Work retained by the CPU |
|---|---:|---|
| [Native frontend](native-frontend.md) | 4 MiB eligible input | Unsupported declarations, rich projections, identity and diagnostics |
| [Import extraction](extraction.md) | 4 MiB eligible input | Unsupported cases and positive script matches |
| [Member resolution](resolution.md) | 16,384 owner requests | Building candidate buckets, incremental replay and final publication |
| [Signature binding](primary-resolution.md) | 32,768 estimated fragments (three per eligible symbol) | Import precedence, syntax overrides and complex buckets |
| [Endpoint ordinals](primary.md) | 16,384 file and symbol IDs | External ID allocation, record offsets and fallback |
| Similarity | 32,768 signatures, 8,192 pairs for scoring | Sketch construction, exact key sort, pair cap, order and confidence |
| [Resident queries](impact/resident/incremental.md) | 1,000,000 relations | Host metadata, results, edit coalescing and small graph queries |

Thresholds are initial routing choices. Hardware speed and graph shape can change the crossover. Set `ENTIRE_GRAPH_GPU_TRACE=1` for per-stage standalone timings and counters on stderr. Extraction counts accepted files, consumed counts substituted scans, and resolution sums owner queries, band keys and scored pairs. The ordinary wire stream contains no timing or backend-specific fields.

## Design notes

[Apple's command-buffer guidance](https://developer.apple.com/library/archive/documentation/3DDrawing/Conceptual/MTLBestPracticesGuide/CommandBuffers.html) motivated grouping histogram, scan, scatter and type summaries into one submission. Source batches reuse allocation within a request. Private memory avoids repeated PCIe scans on the discrete Radeon. CPU work can overlap pipeline creation. [Hornet](https://davidbader.net/publication/2018-bgbb/2018-bgbb.pdf) and [GraphVine](https://arxiv.org/abs/2306.08252) address mutation of sparse GPU graphs. Our implementation keeps a static compressed graph plus a bounded signed overlay. The overlay preserves repeated edges. It is suitable for small edits and needs a fresh base when the cumulative edited set grows past its limit.

[Gunrock](https://arxiv.org/abs/1701.01170) organizes work around active vertices or edges. The local [traversal measurements](impact/) also show that limiting work to the affected nodes can beat broad scans. For the next iteration, profile change detection and stable-ID remapping before tuning more individual kernels. Limit GPU transfers to changed rows and keep declaration ownership, resolution dependencies and graph generations synchronized. Zero-copy input staging needs page-aligned allocation, valid backing lifetime and an explicit memory budget. An aligned synthetic buffer alone does not establish these properties for ordinary Rust allocations.

[GraphBolt](https://www.cs.sfu.ca/~keval/contents/papers/graphbolt-eurosys19.pdf) uses dependencies to restrict recomputation in evolving graphs. [Differential dataflow](https://www.microsoft.com/en-us/research/publication/differential-dataflow/) tracks changes to collections across revisions and iterations. For this index, the next producer should emit additions and retractions from changed resolution buckets, including previously unresolved references whose candidate sets have changed. Keep a full rebuild as the comparison oracle. This would address the remaining gap between a source edit and a known signed edge change. The current adapter starts at the signed changes or compares complete snapshots.

A local probe used 300,000 synthetic signatures and retained 1,199,274 of 4,800,000 band rows in all runs. Wrapping one specially aligned allocation as a shared input buffer took 74.3 ms through GPU key generation and duplicate detection, compared with 174.3 and 174.4 ms for staged copies. CPU filtering and sorting still took roughly 80 ms. These are isolated kernel pipeline samples on a busy machine. The experiment still copied into private device memory. The implementation keeps the regular copy because an arbitrary Rust vector need not satisfy [Metal's backing memory requirements](https://developer.apple.com/documentation/metal/mtldevice/makebuffer%28bytesnocopy%3Alength%3Aoptions%3Adeallocator%3A%29?language=objc). A future test could allocate dedicated pages for full tiles and copy the final partial tile.
