# Does a persistent GPU help the graph index?

Start with the [live GPU pipeline and results](primary.md), [native Metal parser](native-frontend.md) and [hardware-adaptive indexing and resident updates](PIPELINE.md). The source rescan measurements below predate these changes.

The [gpucc study plan](gpucc-study-plan.md) investigates which steps from source parsing through relation discovery can stay on the device.

See the [whole graph residency measurements](impact/resident/) and [batched dependency queries](impact/) for follow-up experiments on Linux, Kubernetes and Angular.

**Keep incremental indexing on the CPU on this machine.** The Radeon saved about 0.39 ms per forced pass over an already resident 38.3 MB source set. Upload cost about 7.61 ms more than computing the same facts on the CPU. A normal edit has no reason to rescan the entire repository.

## Experiment

The [gpucc frontend](https://github.com/kklemon/gpucc/blob/master/src/frontend.cu) and [tiled lexer](https://github.com/kklemon/gpucc/blob/master/src/gpu_lexer.cuh) motivated the experiment. I used [Metal storage modes for Intel and AMD GPUs](https://developer.apple.com/documentation/metal/choosing-a-resource-storage-mode-for-intel-and-amd-gpus) on this Mac. The CPU is a Xeon W-3245. The GPU is a discrete AMD Radeon Pro W5700X. Results do not generalize to Apple silicon or NVIDIA hardware.

[Input preparation](prepare.py) recovered 4,461 JS and TS files from the pinned entire-web tree. Each file was verified against its graph digest. The source holds 38,290,892 bytes in 11,849 tiles. The three literal patterns selected 1,170 candidate files. The same private process retains the compiled pipelines, queue, file offsets, input buffers and result table across generations. The benchmark drives it in process. No background service was installed.

[Stage one](pipeline.metal) computes LF counts, non-ASCII and NUL flags and the fetch/axios/express candidate bit in 4 KiB tiles. Literal matches may cross a tile boundary but never a file boundary. Stage two combines tiles into eight bytes per dirty file in the same command buffer. [The host](persistent.m) submits changed ranges, waits, reads the compact results and patches the CPU table. The private path retains a source copy in device memory. The alternative accesses a shared buffer directly. Each trial includes a full upload, a forced resident rescan, a clean hit, the real LF edit, controlled additions of six bytes each to 45 other files, and both reversions. Known dirty IDs and prepared source bytes are common inputs. A clean hit dispatches nothing on either side.

The CPU uses four GCD tasks with SIMD, or one direct call for a single changed file. The order of CPU and GPU alternates. After every transition all 4,461 answers from each implementation matched an independent scalar reference using memmem and byte counts. The host elides unchanged work on both paths. GPU times include queue submission, staging for changed bytes, synchronization and result collection. They exclude source discovery, Git I/O, shader setup, buffer allocation, initial source packing, graph parsing, semantic resolution and IPC.

## Median time in milliseconds

The first repetition warmed the pipeline. The table uses 31 further observations for each mode. The CPU column is from the private GPU run.

| Work | CPU | Metal private | Metal shared |
|---|---:|---:|---:|
| Whole input including transfer | 1.608 | 9.222 | 19.071 |
| Forced whole rescan without upload | 1.633 | 1.244 | 14.617 |
| One changed file, 4,098 bytes | 0.00112 | 0.203 | 0.215 |
| 45 changed files, 377,022 bytes | 0.0728 | 0.326 | 0.226 |

[Private trials](trials.log) · [Shared trials](shared.log) · [Private p50 and p95](trials.txt) · [Shared p50 and p95](shared.txt) · [Analysis](analyze.py)

The private run requested 38.44 MB of device buffers and 38.57 MB of shared buffers in addition to the host source. Setup took 59.4 ms in that run after an earlier pipeline compilation. Ignoring setup, the observed medians imply about 20 **additional** whole-input scans of equal cost just to repay the first upload. A repeated identical query should be a cache hit. Only materially different queries over stable resident inputs could justify this design. Revisit if a measured workload has many such passes or another stage already holds the input on device. A persistent service would also need invalidation by blob, language and policy, eviction, isolation, and a CPU fallback. This probe measures byte-level work only.

## Reproduction on this Intel Mac

Run from this directory in the original worktree. The private benchmark checkout and snapshots live under .local-comparison/cpu/measure at the repository root and stay outside Git. The input script writes local unmasked source buffers. Remove those files after measurement.

```sh
umask 077
python3 -B prepare.py
xcrun clang -fobjc-arc -fblocks -O3 -march=native -framework Foundation -framework Metal persistent.m -o persistent
./persistent > run-private.log
./persistent shared > run-shared.log
python3 -B analyze.py run-private.log
python3 -B analyze.py run-shared.log
trash slab offsets edit persistent
```
