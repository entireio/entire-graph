# Committed tree through first graph answer

A GPU did not consistently reduce first-answer latency on this Xeon W-3245 with a discrete Radeon Pro W5700X. The time to resolve relations dominates all three full-profile builds. The [resident session](incremental.md) makes repeated numeric graph queries much cheaper than starting a new process for each one. The [stable ID interface](stable.md) also measures what a caller pays for mapping IDs, applying a known edit and reading a changed row.

## Method

[benchmark.py](benchmark.py) starts the release Rust family engine on a committed local Git tree, streams all output into the Rust packer while retaining the NDJSON on disk, opens the new numeric index and waits for the count of vertices with at least one incoming and one outgoing edge. This measures the local experimental command sequence, excluding compilation, acquiring the repositories, pre-existing filesystem cache state and hash verification. It does not build a Go CLI search store or time natural-language ranking. There was no saved graph reuse. The optional stable ID dictionary was off. The packer gained the optional dictionary output during the run, with the ordinary one-argument path used throughout.

The same accelerated companion ran in forced CPU and forced Metal modes. Metal includes the CPU stages and fallback paths described in [the pipeline guide](../../PIPELINE.md). The query process used the requested backend. One sample per mode and profile, CPU first for Angular and Linux, Metal first for Kubernetes. The workstation was also used for development. Small timing differences and filesystem effects should be treated cautiously. For example, the Kubernetes fast run spent 6.80 seconds loading the tree on the Metal run and 2.52 on the CPU run, accounting for nearly all the elapsed difference.

## Results

[Machine-readable observations](end-to-end.jsonl) include exact input trees, per-stage wall times, counters, digests and peak RSS in bytes. Times to first answer include session startup. Peak RSS here covers the producing Rust process alone in decimal MB. The streaming packer runs concurrently and the query session starts later. Their separate RSS maxima cannot be summed to give a measured system peak. RSS also excludes some driver and GPU allocations.

| Repository | Profile | CPU s | Metal s | CPU Rust MB | Metal Rust MB | Relations |
|---|---|---:|---:|---:|---:|---:|
| Angular | fast | 21.27 | 19.69 | 280 | 283 | 159,206 |
| Angular | full | 23.69 | 24.62 | 433 | 455 | 255,009 |
| Kubernetes | fast | 23.30 | 27.59 | 715 | 743 | 693,670 |
| Kubernetes | full | 60.85 | 61.90 | 1,204 | 1,244 | 1,487,920 |
| Linux | fast | 61.03 | 59.47 | 2,738 | 2,762 | 3,246,787 |
| Linux | full | 286.29 | 279.90 | 5,342 | 5,826 | 10,007,850 |

Full Linux time to first answer was 2.2% lower with Metal in this run. Rust peak RSS was 484 MB higher, while the later numeric session used 246 MB versus 323 MB on CPU. The packer peaked at 1,120 MB versus 1,005 MB. Keeping fallback inputs and GPU staging live during construction can increase host memory even when the final projection fits comfortably on the device. The individual contribution of each allocation is unmeasured.

The [compact representation](compact.md) uses 121.63 MB of logical device payload for the full Linux graph. The host keeps rich record text and per-record offsets on disk. The [adaptive neighbor path](incremental.md#automatic-routing-for-small-neighbor-lists) can spend a further 27.81 MB of host memory on Linux to answer short, unmodified rows without a GPU round trip.

## Accuracy and coverage

The runner compared three SHA-256 digests across modes for each of the six input and profile pairs. The first covers the entire ordered NDJSON stream including diagnostics, stable IDs, evidence and summary. The second covers the entire binary index, including offsets beyond 4 GiB. The third covers the first count and 101 directed neighbor responses. The companion reports Metal work separately on stderr. Its extraction and resolution counters count different units and cannot be interpreted as fractions of final symbols or edges.

All six pairs matched on all three digests. Snapshot and index digests also matched the corresponding six saved CPU projections generated before introducing the extraction and resolution kernels.

The full Linux reference itself includes 25,503 parse errors and 34 file-size failures. A separate comparison to the earlier Rust engine found the same diagnostics. Matching the reference preserves the known limitations. It supplies no independent compiler oracle. The Linux fast profile had no eligible Metal resolution work. Its extraction kernel still ran. All three full-profile runs retained language-specific binding on the CPU.

## Bottleneck

The full CPU runs spent 20.04 seconds in relations on Angular, 36.80 seconds on Kubernetes and 169.67 seconds on Linux. The corresponding Metal runs took 20.32, 36.62 and 166.78 seconds. On Linux, population including parsing took 60.38 seconds on CPU and 57.50 seconds on Metal. Similarity took 23.94 and 22.92 seconds. Only selected parts of each stage run on Metal.

A two-second sample during CPU Linux binding found workers waiting to deliver slots while the consuming thread was running flow analysis, including construction of variable-specific regular expressions. That observation identifies a candidate for profiling across the full phase. It does not establish how much total runtime a cache would save. The [earlier high-fan-in traversal benchmark](../README.md) exercises a different workload and its speedup cannot be applied to cold indexing.

## Reproduce

Build the release tools as in [the launcher guide](../../PIPELINE.md) and precompile the [mixed session](incremental.md#run). Use directories named `angular`, `kubernetes` and `linux` under the repository root passed to the benchmark. Verify their tree IDs against the [original fixtures](../fixtures/) for Angular 19.0.0, Kubernetes v1.32.0 and Linux 6.12. The Kubernetes archive includes export substitutions. Run from this directory.

```sh
release=../../../../rust/graph-core/target/release
for profile in fast full; do
  python3 -B benchmark.py --graph "$release/standalone-graph" \
    --pack "$release/examples/resident_index" --session /tmp/graph-metal \
    --repos /path/to/repos --output /path/to/results --profile "$profile"
done
```

Expect at least 15 GB of local temporary space for the two Linux full projections alone. The runner keeps inputs on a mismatch. The digests include repository metadata and absolute paths. Compare modes at the same path, with the same binaries and input revision.
