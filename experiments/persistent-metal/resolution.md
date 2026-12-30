# Metal resolution in the Rust family engine

Two exact integer joins feed existing emitters. The owner join runs before the workspace binder. The similarity join runs after language-specific resolution in the full profile. These stages share a Metal queue and fall back independently. Language-specific call resolution, import binding, symbol identity, source diagnostics and relation serialization remain with Rust.

## Member owners

[Structural resolution](../../rust/graph-core/src/next/facts/structural.rs) packs request-local name IDs into separate exact and case-folded namespaces. The device receives one candidate range per key, a file and directory identity for each type declaration, and the same location information for the unbound methods and fields. [The kernel](../../rust/graph-core/src/next/gpu/resolution.metal) chooses a unique global candidate, or for a nonunique name tries the member's own file before the directory. Two matches at the winning priority mean ambiguity. A duplicated declaration counts twice.

The returned ordinals are used directly as owner targets. Partial type anchors, self-edge rejection and ordered updates still run on the host. Requests carrying incremental resolution state use the existing CPU replay and dependency checks. Automatic selection requires 16,384 owner occurrences. Small batches often cost less on the CPU. The host declines either a declaration table or an owner batch above 1,048,576 rows before packing. Sparse name IDs that would require more than 2,097,152 slots use a compact per-request map instead.

## Similarity resolution

[Similarity](../../rust/graph-core/src/next/similarity.rs) keeps the original 64 unsigned MinHash values per eligible symbol. Metal computes all sixteen four-value band keys with exactly the same FNV-1a byte order and wrapping multiplication. The two-word implementation uses 32-bit operations. A pair of per-band bitsets records occupied and repeated slots. The first thread in a slot sets the occupied bit. Every subsequent thread observing that bit sets the repeated bit. Thus all copies of a duplicated key survive, even the first. Distinct keys landing in the same slot survive conservatively.

Rust sorts those candidates by the original unsigned key and ordinal. Only singleton groups can disappear. They cannot change any pair insertion, group-size limit or the point at which the two-million-pair budget stops the traversal. The device keeps the immutable signature table until Rust submits the sorted, deduplicated pair list. A SIMD group compares all 64 values per pair and returns an integer in the range 0–64. Rust applies the original threshold, rounding and emission order. A failed score dispatch evaluates the same pairs on the CPU.

Automatic band selection starts at 32,768 signatures. Scoring starts at 8,192 candidate pairs. The band pass declines batches above 1,048,576 signatures. The [host](../../rust/graph-core/src/next/gpu/resolution.mm) limits each phase's requested Metal buffers to one eighth of the recommended working set and checks command completion. This limit excludes existing CPU storage. The GPU implementation currently keeps the original CPU signatures until the last successful dispatch to permit exact fallback.

## Focused validation

[Tests](../../rust/graph-core/src/next/gpu/resolution_tests.rs) exercise owner precedence, ambiguity, absent IDs, and invalid ranges. The similarity case checks all sixteen bands of 32,769 generated sketches, including an identical band across every sketch and distinct keys aliasing the same bit. Every true duplicate must survive. Every returned score must equal a direct CPU comparison. Both cases executed on the Radeon Pro W5700X with the production Rust FFI and Metal kernels. The tests require a working GPU for the native assertions.

A separate local synthetic probe used 300,000 sketches with one copied row in each ten. The bitsets reduced the number of key/ordinal pairs sorted from 4,800,000 to 1,199,274. With a warm pipeline, two runs took roughly 174 ms for the GPU key pass including transfers, then 78 ms for host filtering and sorting. Sorting every precomputed key on the same host took 289–300 ms. These figures describe a C++ probe of the sorting workload only. Repository indexing also includes parsing, MinHash construction, candidate deduplication, scoring and output.
