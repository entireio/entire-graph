# Holding the entire Rust snapshot on Metal

For the current experiment, see [hardware-adaptive indexing, resident updates and end-to-end results](../../PIPELINE.md).

For repeated queries and edits, see the [CPU and Metal session protocol and update measurements](incremental.md).

The [compact GPU construction experiment](compact.md) reduces the full Linux device payload to 121.63 MB while retaining every typed adjacency.

This capacity probe keeps every byte of a Rust snapshot in private Metal buffers and a separate index for querying it. It preserves file, symbol, external, relation and diagnostic records, including their strings, evidence, identities, ordering and multiplicity. For each snapshot, all original bytes were read back after the last query and matched the input. Each process held one repository and one profile at a time. This proves the allocations and queries work on this Mac. Metal manages physical residency and may evict buffers under pressure.

## Design

* [Pack](pack_snapshot.py) assigns dense local IDs, retains each record offset and resolves forward references. Each relation stores both endpoints, a one-bit type mask and the record offset. [The host](resident.mm) builds incoming and outgoing compressed sparse row indexes containing relation ordinals. No edges are coalesced. The index takes 12 bytes per node, 24 per relation and eight sentinel bytes. Snapshots of at least 4 GiB add a high 32-bit word for each node and relation offset and the file size.
* Upload the source snapshot in 64 MiB blocks. Reusing the same staging buffer for each block cut Linux fast-profile raw transfer time from 2.258–2.266 seconds to 1.315–1.329 seconds in two runs per variant. Each block still waits for its copy to complete. Reported sizes count logical payload bytes, excluding alignment, temporary buffers, host memory and driver overhead.
* [The kernel](count.metal) counts nodes that meet minimum inbound and outbound degree thresholds under a relation-type mask. The host sends 16 bytes of parameters and reads one 4-byte count per query. The kernel reads the indexes. It does not parse the raw JSON or need the entire text beside it. A separate CPU scan of all edges checked every result.
* Medians exclude the first of 32 calls per run. They include command encoding, dispatch, synchronization and result collection. Transfer columns include staging and allocation. They exclude Rust indexing, JSON decoding, building the compressed rows, compiling the pipeline, CPU verification and final byte checks. These are capacity and latency measurements. The CPU reference prioritizes independence and is not a competitive benchmark.

## Fast profile

| Repository | Nodes | Relations | Raw MB | Index MB | Upload ms, raw + index | Median query ms |
|---|---:|---:|---:|---:|---:|---:|
| Angular | 83,046 | 159,206 | 114.99 | 4.82 | 94 + 5 | 0.125 |
| Kubernetes | 293,040 | 693,670 | 462.54 | 20.16 | 312 + 16 | 0.342 |
| Linux | 1,991,903 | 3,246,787 | 2,146.22 | 101.83 | 1,329 + 78 | 0.521 |

[Fast profile logs](measurements.txt) include the reversed-order Linux transfer control. The device recommended a 17.16 GB working set. All MB and GB values here are decimal.

## Full profile

| Repository | Nodes | Relations | Raw MB | Index MB | Upload ms, raw + index | Median query ms |
|---|---:|---:|---:|---:|---:|---:|
| Angular | 84,132 | 255,009 | 183.85 | 7.13 | 159 + 11 | 0.185 |
| Kubernetes | 294,900 | 1,487,920 | 1,032.74 | 39.25 | 666 + 31 | 0.351 |
| Linux | 5,039,210 | 10,007,850 | 7,141.11 | 360.85 | 4,470 + 304 | 1.423 |

[Full profile logs](full.txt) show all 96 queries matched and all three snapshots survived intact. Linux includes 74,021 file nodes, 4,955,886 symbols and 9,303 external endpoints. Rust marked the full Linux input unsafe with 25,503 parse-error diagnostics and 34 oversized files before the GPU experiment. This tests every emitted record, without assuming every source construct was captured. On the same tree the current Rust routes (ENTIRE_GRAPH_NEXT off and all) emitted identical ordered diagnostics in each profile, including all 25,503 parse diagnostics in full and 249 in fast. The [historical full run](https://github.com/entireio/entire-graph/blob/7a558648980ffd99691665e700390722292e3837/bench/rust-standalone/README.md#full-profile-snapshot-parity) recorded 28,254 parse errors and 34 oversized files.

## Implications

For traversal, keep both directions, dense endpoint IDs, type masks and record offsets in device memory. The full Linux index is about 4.8% of the combined footprint. The host can serve requested source spans and rich metadata from the original snapshot by offset. Use versioned batches of changed files and edges and publish a new generation only when both directions and the host lookup table agree. Fall back to the CPU on stale generations, small sparse requests or memory pressure. A long-lived process, updates and eviction remain design work. This probe retains static buffers across queries within one process.

## Reproduce

Use the same [source trees](../fixtures/) and release Rust companion with `ENTIRE_GRAPH_NEXT=all standalone-graph --profile full REPO`. Save stdout as angular.ndjson, kubernetes.ndjson and linux.ndjson in one directory. Run `bash run.sh DIRECTORY` from here on a Metal Mac with Xcode command line tools and Python 3. Use separate inputs for the fast profile. Set `FRESH_CONTROL=1` for the additional Linux run with a fresh staging buffer for each block. Original snapshots are excluded from Git. Use trusted local inputs with at most 32 relation types and enough device memory for the raw graph and indexes.
