# A Metal parser frontend for the Rust family engine

A [new frontend](../../rust/graph-core/src/next/gpu/frontend.rs) runs before the ordinary per-file declaration workers. It implements GPU tokenization, balanced delimiter parsing, and declaration candidate recognition. The host uses language-specific grammars to decide whether the GPU output is sufficient to construct every required declaration and file fact. A whole file either qualifies or goes through its ordinary CPU frontend. There is no shadow CPU declaration parse on the accepted path. Linking can still need syntax for another purpose, such as projecting package-wide Go routes.

The design takes inspiration from [gpucc's frontend](https://github.com/kklemon/gpucc/blob/master/docs/architecture.md). The Graph implementation uses Metal on macOS. It covers a subset of five languages, with no C preprocessor expansion, general expression parser, type checker or code generation on the GPU. The other language backends remain available on CPU.

## Where work runs

1. The [inventory scheduler](../../rust/graph-core/src/next/inventory.rs) chooses fresh decoded sources for selected families and defers custom budgets and site requests. Individual inputs must be nonempty and at most 128 KiB. The default auto policy requires 4 MiB of eligible input, a Metal build and a usable device. Cached entries preserve their existing reuse rules.
2. The [Metal host](../../rust/graph-core/src/next/gpu/frontend.mm) stages at most 2 MiB and 4,096 files per batch. Two independent arenas allow the next submission to overlap result handling. Each batch uses one command buffer. On a discrete device, a blit moves the source to private memory. The [first kernel](../../rust/graph-core/src/next/gpu/readback.metal) screens for unsupported constructs. A false positive only sends a file to the CPU.
3. [Cooperative lexical analysis and structural parsing](native-kernels.md) use 128 lanes per file. Threads compose lexical states across shards, then reconcile unmatched opener and closer lists. The next pass tags candidate declarations. A discrete device transfers only the live token ranges of successful files. Unified memory uses the same token buffer directly. The high-water allocation bound for the six buffers in each of two arenas is approximately 144 MB on a discrete device, excluding driver overhead and CPU scratch. The bound allows up to one 16-byte token per source byte.
4. Rust verifies byte boundaries, ordering, reciprocal delimiter links and tag counts. [C and C++](native-c.md) support named aggregates, typedefs and function definitions in fast mode. Full mode accepts trivial files, ordinary literal includes and a restricted set of object-like macros and header guards. [Go and JavaScript/TypeScript](native-go-script.md) support restricted declaration units and static script module forms. Unsupported syntax, dialect ambiguity, budget restrictions, device failures or unavailable Metal leave the file with its CPU frontend.
5. Both paths use the engine's existing symbol publication code, import collection, relation ordering and diagnostic stream. The GPU origin of an accepted declaration has no effect on its cache identity. The measurements below check equality of the complete serialized graph.

## Running locally

Use [the release build and session instructions](PIPELINE.md) with the family engine. Set `ENTIRE_GRAPH_NEXT=all` for a direct companion invocation. `ENTIRE_GRAPH_GPU=cpu` forces CPU and `metal` forces eligible work regardless of the size threshold. `ENTIRE_GRAPH_NO_GPU_PARSER=1` bypasses just this new frontend, leaving other acceleration available. Missing hardware and unsupported platforms retain the CPU path. Build with `ENTIRE_GRAPH_NO_METAL=1` to remove Metal linkage.

Set `ENTIRE_GRAPH_GPU_TRACE=1` to see per-language counters on stderr. Language identifiers are 1 C, 2 C++, 3 Go, 4 JavaScript and 5 TypeScript. Submitted files include those later rejected by the GPU prefilter. Structural files yielded validated tokens. Accepted files bypassed the CPU declaration parser. Some accepted files contain no declarations. Entities count the actual records supplied to the host before symbol publication. The frontend timing is included in population time.

Run these focused checks from the repository root with the normal local Cargo environment.

```sh
ENTIRE_GRAPH_NEXT=all ENTIRE_GRAPH_GPU=metal cargo test --locked --offline \
  --manifest-path rust/graph-core/Cargo.toml --bin standalone-graph 'next::gpu::'
python3 -B experiments/persistent-metal/test_frontend.py rust/graph-core/target/release/standalone-graph
```

The Python comparison requires a Metal device. It creates private temporary Git repositories, mixes supported and unsupported inputs, preserves malformed files and crosses the auto threshold. Use `--reference PATH` to compare the new CPU path against a prior executable as well.

## End-to-end measurements

One fresh Rust companion process per input and profile on macOS, Intel Xeon W-3245 and discrete Radeon Pro W5700X. The [benchmark harness](impact/resident/benchmark.py) times local Git tree reading, production of the complete ordered graph, concurrent packing, opening the saved numeric projection, and the first degree count. It then requests 101 varying directed neighbor lists. Hashing occurs after timing. No Go search-store creation, query ranking or compilation is included.

The control used the pre-frontend release binary from this branch in CPU mode. The new release build ran in forced Metal mode, which also enables eligible import, resolution, similarity and resident query kernels. Both used the same release packer and mixed query executable, with no optional key dictionary. The controls ran first while development builds were running. The machine was shared and the filesystem cache was not flushed. These single observations establish output parity and show the scale of each phase. They cannot isolate a causal speedup from the frontend. For a frontend-only comparison, run the new binary twice in Metal mode with and without `ENTIRE_GRAPH_NO_GPU_PARSER=1`.

### Cold process through the first answer

Negative elapsed changes mean less wall time. Peak RSS covers only the producing Rust process in decimal MB. The packer and session have separate memory maxima in [the raw data](native-frontend.jsonl). Those maxima do not measure VRAM and cannot be summed for a process-group peak.

| Tree | Profile | CPU s | Metal s | Elapsed change | CPU MB | Metal MB |
|---|---|---:|---:|---:|---:|---:|
| Angular | fast | 19.47 | 21.19 | +8.8% | 282 | 288 |
| Angular | full | 23.00 | 22.95 | -0.2% | 430 | 445 |
| Kubernetes | fast | 28.05 | 28.55 | +1.8% | 733 | 703 |
| Kubernetes | full | 66.96 | 60.14 | -10.2% | 1,212 | 1,238 |
| Linux | fast | 64.63 | 63.48 | -1.8% | 2,686 | 2,753 |
| Linux | full | 306.96 | 278.59 | -9.2% | 5,353 | 5,884 |

### How much work actually moved

The submitted column counts only eligible files. Accepted MB counts their source bytes only when the CPU declaration parser was bypassed. The last column includes host preparation within the batch loop, kernel compilation on demand, synchronization, validation and declaration publication.

| Tree | Profile | Submitted | Structural | Accepted | Entities | Accepted MB | Frontend s |
|---|---|---:|---:|---:|---:|---:|---:|
| Angular | fast | 6,235 | 2,080 | 333 | 253 | 0.12 | 0.065 |
| Angular | full | 6,235 | 2,080 | 333 | 253 | 0.12 | 0.063 |
| Kubernetes | fast | 10,672 | 1,521 | 928 | 436 | 0.79 | 0.113 |
| Kubernetes | full | 10,672 | 1,518 | 926 | 432 | 0.79 | 0.111 |
| Linux | fast | 59,174 | 45,551 | 30,597 | 623,792 | 288.77 | 4.486 |
| Linux | full | 59,174 | 935 | 205 | 197 | 0.02 | 0.213 |

Linux fast bypassed CPU declaration parsing for 51.7% of submitted files. Population, including the new frontend, still took 28.28 seconds on Metal versus 27.48 on CPU. The 1.15 second reduction in total elapsed time came from other stages. On Linux full the stricter grammar accepted only 17,357 source bytes in 205 files. The CPU still handles preprocessing, syntax trees for complex declarations and diagnostics. Population took 66.24 seconds on CPU and 59.37 on Metal. Relations took 181.89 and 164.58 seconds respectively. This limits the end-to-end benefit even if tokenization becomes free. Peak Rust RSS changed by +531 MB.

Kubernetes full spent 6.89 seconds loading the tree on CPU and 2.52 seconds on Metal. That difference alone accounts for 4.37 seconds of the 6.82 second gap. Its population times were within 0.09 seconds of one another. Angular full was within 0.05 seconds overall. Neither Angular nor Kubernetes routed even 1 MB of source through the complete native path. Across all three inputs these runs show no consistent indexing speedup.

### Warm retrieval

Median latency across the 101 neighbor requests ranged from 16.7–18.4 µs for CPU sessions and 106.4–123.6 µs for forced Metal sessions. The measurements include the session protocol. Small requests were faster on CPU in all six pairs. The [automatic route for short lists](impact/resident/incremental.md#automatic-routing-for-small-neighbor-lists) avoids that round trip when possible.

### Verification

All six pairs matched on three SHA-256 digests each. These cover the complete ordered NDJSON stream including symbol IDs, relations, evidence and diagnostics, the binary index including offsets beyond 4 GiB, and the count plus 101 directed neighbor responses. All six fresh CPU controls also matched the [earlier CPU results](impact/resident/end-to-end.jsonl) for the same trees. The Linux full graph contains 5,039,210 nodes and 10,007,850 edges. Its CPU baseline already reports 25,503 parse errors and 34 oversized files. The comparison establishes parity with that baseline on these inputs. Compiler accuracy remains unverified.

A separate comparison of the release binary used a mixed-language control and a second copy with 96 additional generated C headers to force multiple batches. Auto stayed on CPU for the first, then accepted 103 files in fast and 101 in full for the second. All eight mode/profile/input combinations matched the CPU baseline, including malformed input. The 14 focused tests passed on the Radeon, and the routing test passed on a build compiled without Metal.

### Reproduction

Use the [same trees and executable setup](impact/resident/end-to-end.md#reproduce), retaining the exact Git repository keys. From `experiments/persistent-metal/impact/resident`, set `CPU` to the earlier companion, `GPU` to the new companion, `REPOS` to the parent of the three pinned Git inputs and `OUTPUT` to a new local directory. The harness keeps mismatches and rejects a forced Metal run with no accepted frontend files.

```sh
pack=../../../../rust/graph-core/target/release/examples/resident_index
for profile in fast full; do
  python3 -B benchmark.py --graph "$CPU" --pack "$pack" --session /tmp/graph-metal \
    --repos "$REPOS" --output "$OUTPUT" --profile "$profile" --modes cpu
done
for profile in fast full; do
  python3 -B benchmark.py --graph "$GPU" --pack "$pack" --session /tmp/graph-metal \
    --repos "$REPOS" --output "$OUTPUT" --profile "$profile" --modes metal \
    --reference "$OUTPUT" --require-parser
done
```
