# Updating a resident typed graph

[The session executable](session.cpp) keeps the graph open across commands. The same binary can use the portable CPU path or the Metal path. This is a local experiment over the Rust snapshot's numeric projection. It exposes typed neighbors and degree counts. Parsing, stable ID assignment, deciding which facts changed, rich relation evidence and CLI query ranking remain outside this process.

## Run

Work in this directory. Start from the [same input snapshots](README.md#reproduce). Use a trusted local little-endian snapshot. The following example allocates an extra node ID for the edited Angular tree.

```sh
python3 pack_snapshot.py /path/to/angular.ndjson angular.idx
ENTIRE_GRAPH_GPU=auto bash session.sh angular.idx 83047 <<'SESSION'
count 0 2
1 1 0
1 0 1
apply 0 2
50432 83046 1 1
50432 55140 4 1
neighbors 1 83046 in 1
count 1 2
1 1 0
1 0 1
quit
SESSION
```

The wrapper compiles in a temporary directory. For repeated measurements build once and run the executable from this directory. The mixed executable needs the Metal sources at startup.

```sh
xcrun clang++ -std=c++17 -O3 -x objective-c++ -fobjc-arc -fblocks -framework Foundation -framework Metal session.cpp -o /tmp/graph-metal
c++ -std=c++17 -O3 session.cpp -o /tmp/graph-cpu
python3 test_session.py /tmp/graph-cpu /tmp/graph-metal
```

On a CPU-only machine use the second build and pass just its binary to the test. The second test argument explicitly expects a Metal device. The default `ENTIRE_GRAPH_GPU=auto` selects Metal from one million relations, subject to device limits and a conservative working-set estimate. This heuristic favors CPU startup for smaller graphs. `cpu` disables Metal. `metal` bypasses the size threshold. Unsupported or missing Metal, empty graphs and Metal initialization failures fall back to CPU. Failure of a running device ends the session, so a caller must replay the last acknowledged generation. The limits apply to both backends.

## Protocol

The process accepts `FILE.idx [UNION_NODE_COUNT]` and prints `ready BACKEND N M` when the resident graph is ready. The optional count reserves additional zero-degree node IDs. These participate in zero-threshold counts from the start. The host owns stable ID and type-bit mappings for the lifetime of the session. Use a new session for an incompatible mapping or a larger ID space. All fields are decimal. A request is a command line followed by the specified number of rows.

| Command | Rows | Successful response |
|---|---|---|
| `status` | None | `ok GEN` |
| `apply GEN K` | K rows of `source target one_hot_type_mask signed_multiplicity` | `ok NEW_GEN` |
| `count GEN K` | K rows of `type_mask minimum_incoming minimum_outgoing` | `ok GEN count…` in request order |
| `neighbors GEN NODE in\|out TYPE_MASK` | None | `ok GEN length neighbor:type_bit…`, sorted by type then ID with repeats |
| `quit` | None | Exits |

A type mask selects the union of its type bits. Use 4294967295 for all types. The one-hot bits follow first appearance in the snapshot. Node IDs follow first appearance including forward references. `apply` starts from generation zero and increments even for a successful empty batch. Requests run serially. An invalid generation, out-of-range ID, negative resulting multiplicity, invalid mask or oversized net patch yields `error rejected CURRENT_GEN` without publication. A truncated multiline request or more than 131,072 declared rows terminates the stream. Query batches support 1–32 requests. Both implementations require at most 2²⁷ nodes, 32 relation types and 1,073,741,823 base edges plus net positive changes, subject to available memory.

## Representation and consistency

The [base CSR](compact.md) is immutable. The [host](typed.hpp) combines signed changes by typed edge key, retaining up to 131,072 net keys. Each publication rebuilds and uploads only the cumulative sparse overlay. Cost grows with the dirty set since opening the session. A workload that continually touches new edges must periodically rebase. The host keeps a copy of the overlay for composition. It releases the flat input after constructing the graph.

[Metal](incremental.metal) validates negative multiplicity against the less-connected endpoint's row. A successful GPU completion swaps in the candidate buffer and advances the generation. A reversal restoring the base frees the overlay. Each batch's final type-filtered degrees equal the base degrees plus the selected edits. For a repeat query, the GPU adjusts the cached base counts by testing only changed nodes before and after. Changing query parameters first triggers a fresh base scan. Neighbor retrieval reads the selected row and matching signed changes on device. Atomic deletion counters preserve repeated identical edges. Large result sets resize the output buffer and retry, and the host sorts for deterministic ordering.

## Measurements

On a Xeon W-3245 and Radeon Pro W5700X, the following [raw results](incremental.txt) use the three pinned fast-profile snapshots. Each [patch](edits/) comes from a controlled one-file source edit in a local copy of a real repository, projected by comparing typed edge multiplicities from freshly indexed before/after Rust snapshots. Each creates one declaration and one import. The first line is the union node count, followed by the two edit rows. The paths were `packages/core/src/application/application_ref.ts`, `pkg/kubelet/kubelet.go` and `kernel/fork.c`. The fixtures depend on the exact snapshot order and should only be used with matching inputs.

| Graph | Patch bytes | Publish ms | Adjust 32 counts ms | Base scan 32 ms | Neighbor ms |
|---|---:|---:|---:|---:|---:|
| Angular | 80 | 0.217 | 0.116 | 0.279 | 0.105 |
| Kubernetes | 80 | 0.226 | 0.110 | 0.714 | 0.099 |
| Linux | 80 | 0.241 | 0.121 | 3.765 | 0.112 |

These timings start with numeric edge changes, a resident graph and a warmed query batch. They include application, GPU synchronization and result collection for their respective operations. They exclude parsing, resolution, patch detection, initial mapping and indexing, verification and protocol I/O. The benchmark repeats the edit and reversal 12 times and takes 11 post-warmup medians for publication and counts. Neighbor medians cover all 24 calls including the first. The unedited CSR and both directions of the overlay were verified against freshly rebuilt CPU rows. Kubernetes and Linux kept the same 32 aggregate answers despite the added edges. Their individual typed neighbor lists changed and were checked independently.

Each graph also received a controlled 2,049-row batch of retargeted edges and duplicate self loops. Additional checks cover stale reads and writes, generation overflow, underflow, malformed masks, empty changes, composing successive edits and reversions. The [session test](test_session.py) compares randomized edit sequences with a Python multiset including 1,300 repeated loops, output resizing, all type bits and zero thresholds.

```sh
xcrun clang++ -std=c++17 -O3 -march=native -fobjc-arc -fblocks -framework Foundation -framework Metal incremental.mm -o /tmp/graph-incremental
for name in angular kubernetes linux; do
  /tmp/graph-incremental "/path/to/$name.idx" "edits/$name.delta"
done
```

## Automatic routing for small neighbor lists

The CPU can answer very small adjacency lookups in less time than one Metal submission takes. In auto mode on a Metal session, [a bounded host directory](short_rows.hpp) encodes base row lengths in two bit planes per 64 nodes and retains the endpoints for one- and two-edge rows. Each row has a separate entry per direction. A popcount gives the index of the first stored neighbor. Up to two results are already in canonical order. Larger lists and directions with pending changes are read from Metal. A reversal makes the original row eligible again. If the directory would exceed 32 MiB the session keeps all lookups on the GPU. Forced Metal runs bypass this optimization.

[Results](retrieval.jsonl) from the full-profile snapshots, measured over 1,001 varying neighbor calls per repository per mode including the local pipe round trip, in milliseconds. All answer hashes agreed. These timings assume the executable is already built. Reopen includes process startup and loading the saved numeric graph. The input files may be in the filesystem cache.

| Repository | CPU p50 | Metal p50 | Auto p50 | Auto p95 | Auto reopen | Additional host bytes |
|---|---:|---:|---:|---:|---:|---:|
| Angular | 0.0161 | 0.1141 | 0.0162 | 0.0271 | 15.6 | 0 |
| Kubernetes | 0.0177 | 0.1215 | 0.0187 | 0.1456 | 129.7 | 1,694,184 |
| Linux | 0.0162 | 0.1145 | 0.0159 | 0.1231 | 448.2 | 27,811,748 |

Angular used CPU throughout in auto mode. Kubernetes and Linux retained the Metal graph. Reopen costs include building the directory and were higher than pure CPU in these two cases. An earlier experiment retaining only singletons left Kubernetes median lookup at 0.1061 ms. Including two-edge rows reduced it to 0.0187 ms. Long or edited rows still pay the submission cost.

Run `python3 -B retrieval.py SESSION angular.idx kubernetes.idx linux.idx` for the full-profile snapshots from [the indexer](../../PIPELINE.md). Use `python3 -B test_adaptive.py SESSION` for a controlled comparison of 425 protocol responses across bit boundaries, sparse changes, duplicate typed edges and reversals. These checks require a Metal-capable build and device.
