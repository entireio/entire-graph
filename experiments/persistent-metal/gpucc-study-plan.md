# Studying gpucc for Graph

**Decision to make** — Which parts of Graph can stay on the GPU from source bytes through resolved edges, how much CPU work would that eliminate, and where should Graph switch to the CPU?

Start by tracing one Linux C call through both implementations. Pick a call through a header macro with two possible targets in different scopes. Follow its spelling, expansion, declaration, binding and final representation. Repeat with an unresolved name. This exposes exactly where Graph needs information a compiler can discard.

## Establish the performance budget

The [existing runs](primary.md#end-to-end-results) measured one cold process per case on a Xeon W-3245 and Radeon Pro W5700X. The CPU control used a different producer and packer. These observations motivate the study and cannot isolate the effect of Metal.

| Full profile | CPU to first answer | Live Metal to first answer | Metal route relation stage |
|---|---:|---:|---:|
| Linux | 307.77 s | 272.12 s | 163.01 s |
| Kubernetes | 64.29 s | 63.47 s | 38.53 s |
| Angular | 23.96 s | 25.71 s | 21.12 s |

A 10× improvement over that Linux CPU run would require **30.78 seconds**. Even removing the entire relation stage would leave about **109 seconds** with other work unchanged. Account for the remaining gap in population, similarity, I/O and publication before proposing a 10× design.

Linux already puts all 10,007,850 edges on the device. Only 7,342 of 59,174 submitted files bypass CPU declaration extraction. Measure coverage by source bytes, function bodies, resolved references and CPU time avoided. Count each unit of fallback work, including duplicate parsing.

## Trace the source in parallel

Pin both revisions first. Each investigator writes one short Markdown note with commit, file and line references on both sides. For each stage record the producer, buffer layout and size, consumer, lifetime, synchronization, overflow behavior and fallback. Mark observations separately from estimates.

| Owner and note | Source investigation | Decision |
|---|---|---|
| Input and reuse · `input.md` | Follow [host VFS](https://github.com/kklemon/gpucc/blob/master/src/host_vfs.hpp), [frontend](https://github.com/kklemon/gpucc/blob/master/src/frontend.cu) and [daemon](https://github.com/kklemon/gpucc/blob/master/docs/daemon.md) through header discovery, macro environments, uploads and invalidation. Compare [Graph dependency checks](../../rust/graph-core/src/next/incremental.rs). | Which source and header buffers can be shared across configurations? Which edits invalidate tokens, declarations or bindings? |
| Parsing and scheduling · `parser.md` | Trace the [lexer](https://github.com/kklemon/gpucc/blob/master/src/gpu_lexer.cuh), [structural index](https://github.com/kklemon/gpucc/blob/master/src/gpu_struct_index.cuh) and [architecture variants](https://github.com/kklemon/gpucc/blob/master/docs/architecture.md). Compare work per translation unit, block and function with [Graph’s Metal frontend](native-frontend.md). | Where can independent function bodies replace whole-file CPU fallback? Quantify divergence, long functions, scratch space and Metal limits. |
| Semantics and output · `bindings.md` | Follow [declarations](https://github.com/kklemon/gpucc/blob/master/src/gpu_decl_pass.cuh), [types](https://github.com/kklemon/gpucc/blob/master/src/gpu_types.cuh) and [function code generation](https://github.com/kklemon/gpucc/blob/master/src/gpu_func_codegen.cuh) to the last point retaining source provenance. Compare [Graph resolution](primary-resolution.md) and [publication](../../rust/graph-core/src/next/resident.rs). | Can device tables produce scoped references and typed edges directly? Identify where to preserve unused declarations, inactive branches, ambiguity, diagnostics and stable IDs. |
| Lead · `costs.md` | Reconstruct both workloads, trace the critical path and reconcile the three notes against [Graph timings](primary.jsonl). | Rank each technique by seconds removable, extra live bytes and accuracy risk. Choose **adopt**, **adapt** or **reject** with evidence. |

## Separate the workloads

1. **Matched Linux frontend.** Reconstruct the [gpucc kernel configuration](https://github.com/kklemon/gpucc/blob/master/docs/linux-kernel.md) and [benchmark](https://github.com/kklemon/gpucc/blob/master/docs/benchmarks.md). Pin the kernel revision, configuration, 1,648 translation units, generated headers, defines, include order and compiler flags. Record unique raw bytes and expanded bytes. Compare only equivalent work through the last shared stage. Check the actual input manifest before claiming a match.
2. **Whole Graph.** Preserve the complete Linux 6.12, Kubernetes v1.32.0 and Angular 19.0.0 trees from the local runs. Include Git, all source files, semantic relations, lossless snapshot, numeric index, adjacency and first answer. Measure warm retrieval separately. Keep the existing full-output timing even if investigating deferred serialization.
3. **Hardware.** Reproduce CUDA timings only on an available, authorized NVIDIA host. The local Radeon runs Metal. Keep published RTX 3090 results separate and label any unreproduced measurements. Do not extrapolate a Graph speedup from compiler throughput.

## Measure what would actually disappear

Use the same revision and release build for CPU, forced Metal and automatic selection. Alternate their order for at least five isolated runs per case in fast and full profiles. Record cache state, all trial times, median and range. Separate cold builds, unchanged reopen, leaf edits, high-fanout header or export edits, adding a previously missing name, and reverts.

- Split relation time into candidate discovery, imports, binding, call and data-flow analysis, deduplication, endpoint mapping and serialization. Trace CPU work, GPU execution, transfers and waits on one timeline. Exclude overlap when estimating savings.
- Track simultaneous process memory, device allocations, staging copies, bytes crossing the host boundary and retained buffers across revisions. Report unavailable device counters explicitly. Measure median and p95 latency for individual and batched queries.
- Compare complete ordered snapshots, numeric indexes, diagnostics and query replies against a clean CPU rebuild after every transition. Independently check selected declarations, locations and call targets with Clang under the same flags, Go type information and the TypeScript checker. Investigate each disagreement, including shared CPU and GPU mistakes.

## End with one implementation decision

Draw the proposed data path from source buffers through tokens, scopes, declarations and references to compact edges. Mark every host crossing and the smallest safe unit of CPU recovery. For each proposal subtract added dispatch, transfer and fallback costs from removable critical-path time. Show the optimistic ceiling and a realistic range.

The first candidate is a complete Linux C path from a macro-expanded call to a resolved edge with source evidence. Select it only if the traces show meaningful end-to-end savings. Otherwise name the higher-impact bottleneck and the evidence that changed the choice. Specify how the winning design would handle Go and TypeScript, what remains language-specific, and when automatic selection should keep work on CPU.

The study is complete when the notes explain the observed gains and regressions, identify what remains unmeasured, and give one falsifiable experiment with a time budget, memory budget and zero unexplained output differences. Implementation follows that decision.
