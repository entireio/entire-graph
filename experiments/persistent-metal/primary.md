# Live Metal indexing and incremental reuse

The local Rust family engine can produce the rich graph, build a numeric index, and serve queries from the same process. The live route keeps the compact edges on Metal through adjacency construction, edits and queries. It still uses the CPU for Git, language-specific checks, unsupported parsing, much of semantic resolution and lossless record publication.

## Run

From the repository root with the [normal pinned build environment](PIPELINE.md#build-and-query), build the companion with the embedded session on a Metal-capable Mac. The experimental build embeds both session shaders directly from this checkout. It has no runtime shader downloads.

```sh
ENTIRE_GRAPH_EMBED_SESSION=1 cargo build --manifest-path rust/graph-core/Cargo.toml \
  --release --locked --offline --bin standalone-graph --example resident_index
cd experiments/persistent-metal/impact/resident
export ENTIRE_GRAPH_GPU=auto
export ENTIRE_GRAPH_GPU_TRACE=1
export ENTIRE_GRAPH_RESIDENT_CACHE=/path/to/private/cache
bash project.sh live /path/to/repository /path/to/new-generation full <<'REQUESTS'
count 0 1
4294967295 1 1
neighbors 0 0 out 4294967295
quit
REQUESTS
```

Pick a new generation directory for each build. To index a later commit, reuse the private cache and choose another generation directory. Omit the cache variable for one-off indexing. Use `project.sh open DIRECTORY` to query an existing snapshot. The protocol accepts [typed edits, counts and neighbors](impact/resident/incremental.md). A session edit affects that session only. The emitted snapshot stays immutable. No background daemon or filesystem watcher is installed.

The launcher selects the family route. `ENTIRE_GRAPH_GPU=metal` requests all eligible stages, `cpu` disables Metal, and `auto` chooses based on device and workload, including a 16,384-node threshold for endpoint lookup and one million edges for a Metal query session. The [earlier thresholds](PIPELINE.md#selection) apply to individual passes. The original CLI route remains available. Builds without embedded session support use direct indexing and then start the separate query session. The sorted key dictionary option `GRAPH_KEEP_KEYS=1` still uses the stream packer and the separate session for [stable ID edits](impact/resident/stable.md).

## How the graph reaches the device

1. The cooperative lexer and structural kernels screen and parse batches of decoded bytes. The host consumes paired delimiters, spans and candidate tags. The new adapters accept [C-family header declarations](primary-c.md) and [more Go and script bodies](primary-script-go.md). A file that cannot be projected in full falls back as a unit.
2. For supported [type lookups](primary-resolution.md), a Metal kernel reads packed signature fragments and probes a workspace declaration table. It computes same-file, unique and directory candidates, including ambiguity. Rust retains import precedence, type constraints, syntax overrides and CPU fallback for unsupported cases. Existing member, import and similarity kernels remain enabled.
3. During ordinary publication the [typed projection](../../rust/graph-core/src/next/resident.rs) takes file and symbol IDs directly from Rust. It builds a [device hash table](../../rust/graph-core/src/next/gpu/ordinals.metal) in publication order. The slot hash only selects candidates. An endpoint must match the complete spelling. Duplicate IDs, unknown endpoints and incomplete references cannot silently become edges. External IDs get deterministic first-use ordinals on the host.
4. One submission resolves a bounded batch of IDs and packs the resulting ordinal pairs into private device buffers. Each pair occupies eight bytes, with 27 destination bits and five relation-type bits. The rich NDJSON still records IDs, evidence and diagnostics. A separate numeric sidecar supports reopening and includes the high words of offsets beyond 4 GiB. This avoids the second JSON parse. The device result is also read back to persist that sidecar. Rust retains the ID arena during projection to allow recovery after a dispatch failure.
5. The [embedded session](../../rust/graph-core/src/next/gpu/ordinals.mm) joins the private batches by device-to-device copies and runs histogram, prefix sum, scatter and type summaries on Metal. When the table, allocation or device cannot serve the workload, the session can open the durable index before the first reply. After publication a session failure cannot silently reset its generation. Small forced GPU neighbor requests have dispatch overhead. The separate adaptive query session also supports a short-row CPU directory.

The live route eliminates the disk reload of the numeric graph on successful GPU handoff. The rich graph is still serialized and the host still maintains language facts, candidate tables and deduplication state. Tokens and syntax trees do not live indefinitely on the device. The GPU owns the live numeric topology. A large fraction of the cold CPU work remains in the language engines.

## Persistent cache

The optional [generation file](../../rust/graph-core/src/next/provider/persistent.rs) scopes records by executable digest, repository, profile and family route, then by file path, language, blob and extension. A checksum protects each frame. Files with local diagnostics take the fresh path. Declarations can be reused independently of relation fragments. [Dependency checks](../../rust/graph-core/src/next/incremental.rs) include missing names, environment, projections and late route changes. Global passes still run. A workspace resolution failure prevents publication of answer fragments.

Replaying a cached pass consumes its rows. The next generation copies still-valid frames from the previous open file and rechecks their digests before writing. This prevents the third build from seeing empty relations after a warm second build. A private temporary file replaces the old one by rename after successful output. The maximum generation size is 192 MiB, with a 16 MiB per-frame limit. Over-budget files can be recomputed. Use a trusted writable cache directory outside the indexed repository. A cache miss, truncated record or invalid checksum causes recomputation.

## End-to-end results

The [observations](primary.jsonl) cover Angular 19.0.0, Kubernetes v1.32.0 and Linux 6.12 on an Intel Xeon W-3245 Mac with a discrete Radeon Pro W5700X. Each pair used the same local Git tree, profile and repository key. One cold process per case ran on a shared workstation with unflushed filesystem caches. Development builds overlapped some runs. The first answer includes reading Git, building the graph, writing both outputs, building adjacency and answering a degree query. It excludes verification hashing, Go search-store creation and ranking.

The control uses the pre-frontend companion in CPU mode, the streaming index packer and a separate CPU query process. The candidate uses the live companion with Metal forced. The optional cross-process frame cache was off for both. The Linux full candidate includes the stricter C annotation fallback. The other five runs predate this guard, which applies only to full C header declarations. Angular has no eligible C files and Kubernetes full accepted none. The final Linux full build also includes the data-flow replay change, which affects only jobs using the optional frame cache.

### Seconds to first answer and peak RSS

Negative changes indicate lower wall time. The baseline reports its producer and packer separately, the candidate runs in one process. RSS is in decimal MB and excludes some driver and device memory. Separate maxima cannot be added to recover a concurrent peak.

| Tree | Profile | CPU s | Live Metal s | Change | CPU Rust MB | CPU pack MB | Live MB |
|---|---|---:|---:|---:|---:|---:|---:|
| Angular | fast | 20.34 | 20.48 | +0.7% | 290 | 23 | 334 |
| Angular | full | 23.96 | 25.71 | +7.3% | 434 | 26 | 506 |
| Kubernetes | fast | 26.91 | 29.56 | +9.9% | 728 | 83 | 811 |
| Kubernetes | full | 64.29 | 63.47 | -1.3% | 1,202 | 111 | 1,315 |
| Linux | fast | 65.20 | 66.31 | +1.7% | 2,749 | 478 | 3,024 |
| Linux | full | 307.77 | 272.12 | -11.6% | 5,326 | 1,002 | 6,817 |

### Observed device work

The first column of numbers counts files bypassing CPU declaration extraction over all files submitted. Entities count declarations before publication. Signature scans count fragment scans replaced by Metal results. Binding decisions count selected targets, including multiple lookups during a scan. They are not unique emitted edges. Endpoint ordinals count IDs resolved by the persistent dictionary. The final column counts complete typed pairs passed to GPU adjacency construction.

| Tree | Profile | Accepted / submitted | Entities | Signature scans | Binding decisions | Endpoint ordinals | Resident edges |
|---|---|---:|---:|---:|---:|---:|---:|
| Angular | fast | 906 / 6,235 | 1,403 | 0 | 0 | 309,843 | 159,206 |
| Angular | full | 906 / 6,235 | 1,403 | 2,545 | 7,692 | 492,328 | 255,009 |
| Kubernetes | fast | 1,184 / 10,672 | 5,693 | 0 | 0 | 1,266,942 | 693,670 |
| Kubernetes | full | 1,182 / 10,672 | 5,689 | 256,810 | 110,083 | 2,808,931 | 1,487,920 |
| Linux | fast | 30,597 / 59,174 | 623,792 | 0 | 0 | 6,433,376 | 3,246,787 |
| Linux | full | 7,342 / 59,174 | 423,858 | 2,075,369 | 1,845,064 | 19,952,716 | 10,007,850 |

### Where the time went

Each pair shows CPU / Metal. Stages are in seconds except the final column, which reports median round-trip latency for 101 directed neighbor requests in microseconds. These stage excerpts omit similarity, session startup and other work. The direct route includes dictionary setup in symbol publication and endpoint mapping during relation processing. The baseline runs its packer concurrently.

| Tree | Profile | Git | Population | Symbols | Relations | Finish | Neighbor µs |
|---|---|---:|---:|---:|---:|---:|---:|
| Angular | fast | 0.66 / 0.64 | 1.20 / 1.25 | 0.21 / 0.17 | 18.05 / 18.26 | 0.01 / 0.01 | 17.8 / 128.1 |
| Angular | full | 0.53 / 0.56 | 2.37 / 3.13 | 0.21 / 0.18 | 20.03 / 21.12 | 0.06 / 0.07 | 21.0 / 108.5 |
| Kubernetes | fast | 4.35 / 7.33 | 10.66 / 10.52 | 0.97 / 0.67 | 10.10 / 10.34 | 0.01 / 0.04 | 19.2 / 123.7 |
| Kubernetes | full | 3.04 / 2.68 | 16.85 / 16.49 | 0.85 / 0.62 | 38.30 / 38.53 | 0.69 / 0.47 | 19.1 / 125.5 |
| Linux | fast | 8.66 / 9.01 | 27.60 / 32.99 | 4.88 / 3.42 | 18.99 / 17.09 | 0.04 / 0.15 | 21.0 / 153.6 |
| Linux | full | 8.56 / 8.28 | 66.07 / 60.15 | 13.98 / 9.52 | 181.78 / 163.01 | 0.97 / 1.17 | 44.7 / 139.9 |

The live route kept all 10,007,850 full Linux edges on device. Its 6,817 MB process peak exceeded the CPU producer's 5,326 MB peak by 1,491 MB. The producer and separate packer have different lifetimes, so this is not a measure of total system memory growth. Full Linux relation time changed from 181.78 to 163.01 seconds. The file population stage changed from 66.07 to 60.15 seconds. These runs do not isolate the effect of any one kernel. Hardware contention matters, as does filesystem state. For example, Kubernetes fast spent 7.33 seconds in Git on Metal and 4.35 seconds on CPU. Angular full spent 21.12 seconds in relations despite processing 906 files through the new declaration path.

There was no consistent end-to-end speedup. The small round-trip neighbor requests were faster on CPU. The GPU path still pays for rich graph publication, transferring identifiers, synchronizing endpoint batches, CPU handling of general syntax and binding, and the global passes. Retaining the typed pairs only eliminates reloading them to build the live adjacency tables.

### Checks

All six final pairs matched on the full ordered NDJSON, binary index and count plus 101 directed neighbor replies, each compared by SHA-256. The CPU controls also matched the earlier [saved hashes](native-frontend.jsonl). This checks equivalence to the CPU engine on the selected inputs. The Linux reference already reports 25,503 parse errors and 34 oversized files. Compiler completeness remains unverified.

A first full Linux attempt during concurrent builds took 294.62 seconds and failed parity. Two large Realtek C inputs, `rtw8852a_table.c` and `rtw8852c_table.c`, hit the CPU fallback's five-second parse limit. The graph lost one macro and one relation. The final Linux run used the same deadline with no competing builds. The timing table includes only runs that passed the complete comparison.

The focused suite passed 15 Metal tests. The two opt-in corpus checks were exercised separately on [C headers](primary-c.md) and [Go and script inputs](primary-script-go.md). A portable build with Metal disabled passed four routing and replay tests. The mixed large-batch frontend comparison passed all eight mode, profile and size combinations.

The [mixed-language regression](impact/resident/test_primary.py) exercises two profiles, CPU, auto and forced Metal across a cold build, a warm build, a body edit, a changed export plus a formerly missing name and a truncated cache. It checks all incoming and outgoing rows, signed duplicate edits, rejection of stale reads, reversal, and equality with freshly packed CPU output. The [directory regression](impact/resident/test_revisions.py) uses three real subtrees from the pinned projects. It compares each graph, including delayed data-flow edges, against a cold reference before an edit, after the edit and when reopening the edited tree. It also checks the first count against the reference index. These smaller tests exercise persistence separately from the whole-project cold measurements.

All [nine subtree measurements](primary-revisions.jsonl) matched fresh CPU snapshots, numeric indexes and reference degree counts. File counts below include every regular blob in the source directory before exclusions. Reuse columns denote numbers of files. The last column counts data-flow relations in the reopened edited graph.

| Project | Directory | Files | Edit declarations reused | Edit resolutions reused | Reopen resolutions reused | Data flows |
|---|---|---:|---:|---:|---:|---:|
| Angular | packages/core/src | 365 | 358 | 0 | 359 | 1,810 |
| Kubernetes | pkg/kubelet | 686 | 566 | 541 | 567 | 1,633 |
| Linux | kernel | 592 | 176 | 0 | 176 | 3,604 |

The Kubernetes edit reused 541 resolution fragments. Changes to the declaration surface in the Angular and Linux samples invalidated all recorded resolutions. These builds still reused file declarations. With the edited source unchanged, the third runs reused 359, 567 and 176 resolution fragments respectively. Global passes, Git reads, projection and snapshot publication remain part of a warm invocation.

### Reproduction

Use the pinned inputs and [query executable setup](impact/resident/end-to-end.md#reproduce) with the build above. Run from `experiments/persistent-metal/impact/resident`. Set `CPU` to the reference companion, `GPU` to the live companion, `REPOS` to the parent directory of the three local Git inputs and `OUTPUT` to a fresh directory. The benchmark checks the immutable input revision, validates requested backend use, retains mismatches, and rejects a forced live run that did not assemble all edges from GPU buffers.

```sh
pack=../../../../rust/graph-core/target/release/examples/resident_index
unset ENTIRE_GRAPH_RESIDENT_CACHE
for profile in fast full; do
  python3 -B benchmark.py --graph "$CPU" --pack "$pack" --session /tmp/graph-metal \
    --repos "$REPOS" --output "$OUTPUT" --profile "$profile" --modes cpu
  python3 -B benchmark.py --graph "$GPU" --pack "$pack" --session /tmp/graph-metal \
    --repos "$REPOS" --output "$OUTPUT" --profile "$profile" --modes metal \
    --reference "$OUTPUT" --require-parser --live
done
python3 -B test_primary.py --graph "$GPU" --pack "$pack" --reference "$CPU"
python3 -B test_revisions.py --graph "$GPU" --pack "$pack" --reference "$CPU" --repos "$REPOS"
```
