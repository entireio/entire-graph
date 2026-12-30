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
