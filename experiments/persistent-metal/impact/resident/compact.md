# Building the graph on Metal from packed edges

Keep opaque IDs, strings, source spans, diagnostics, record ordering and per-occurrence metadata in the host snapshot. Give Metal every node and every typed edge, including self loops and duplicates. Only a count crosses back per query. On this Radeon Pro W5700X the full Linux snapshot and its indexes occupied 7,502 MB of logical device buffers. The compact graph occupied **121.63 MB**, a 98.4% reduction. This is device payload after construction. It excludes host copies, staging buffers, temporary build storage, result buffers, driver overhead and verification reads.

## Construction

[The host](compact.mm) packs each relation as a source ordinal and a 27-bit target ordinal with a five-bit type. The Linux upload is 80.06 MB. The input requires a nonempty graph, at most 134,217,728 nodes, at most 32 types and at most 1,073,741,823 edges. Hardware buffer limits may be smaller.

[The kernels](compact.metal) build both directions in one command buffer. A histogram counts the outgoing and incoming rows. A hierarchical exclusive scan creates their offsets. Atomic scatter fills both lists and reuses the cursors as final row ends. Each block of 64 entries stores a type mask so a filtered scan can skip blocks that contain no matching types. Partial blocks on row boundaries are read directly.

The graph preserves typed connectivity and multiplicity. Atomic scatter permits arbitrary order within a row. A consumer needing deterministic evidence, individual edge identity or confidence must consult the host snapshot. This remains an isolated static prototype. It does not change the Rust frontend, persistent store or user-facing query behavior.

## Results

[First run](compact.txt) and [independent repeat](repeat.txt) list full then fast, each in Angular, Kubernetes, Linux order. All times below are milliseconds from the first run. Build starts from validated numeric records, after JSON decoding and ID assignment. Host packing uses four tasks. GPU build includes allocation, upload, dispatch, index construction and synchronization. CPU construction uses one worker per direction. These are individual build observations. Pipeline compilation and verification are excluded.

| Full profile | Device MB | Pack + GPU build | CPU build | CPU query p50 | GPU query p50 | GPU query p95 | 32 CPU queries | GPU batch of 32 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Angular | 2.75 | 7.21 | 2.23 | 0.097 | 0.100 | 0.163 | 3.20 | 0.224 |
| Kubernetes | 14.45 | 10.44 | 12.95 | 0.323 | 0.111 | 0.175 | 10.71 | 0.812 |
| Linux | 121.63 | 44.38 | 122.10 | 3.981 | 0.299 | 0.457 | 115.68 | 6.041 |

Linux repeat results were 44.12 ms pack and build, 0.295 ms median GPU query and 6.180 ms per GPU batch. The earlier [whole snapshot probe](README.md) measured a 1.423 ms median single Linux query using indirection through relation records. Both use the same sequence of degree thresholds and type masks, with different trial counts. On Angular single queries were near parity and CPU construction won.

The benchmark counts nodes passing inbound and outbound degree thresholds with optional type filtering. A trial issues 32 individual GPU calls, 32 four-worker CPU calls and one two-dimensional GPU dispatch covering all 32 requests. A batch comparison includes the savings from submitting the queries together. There is no fused CPU batch implementation. Timings include synchronization and count collection. The first trial warms up and the following eleven contribute to the reported medians. These are scan queries over an already extracted graph. They do not measure end-to-end indexing, source parsing, incremental edits or the latency of following a single edge.

## Verification

Each run compares 768 timed and warmup answers and 64 additional answers with CPU counts. Additional cases cover all 32 type bits, empty and alternating masks and degree thresholds across 64 and 128. Readback checks all row boundaries and sorted lists of typed neighbors against the independent CPU build. Across three repositories, two profiles and two runs, all 9,984 answers and all row contents matched. Five extra synthetic checks exercised 1, 128, 129, 256 and 32,768 nodes with padding lanes, loops and repeated edges.

Use `COMPACT_ONLY=1 bash run.sh DIRECTORY` with the [same inputs](README.md#reproduce). Omit the variable to include whole-snapshot allocation as well.
