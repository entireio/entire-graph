# CPU indexing on local repository snapshots

The [main vs. branch comparison](main-vs-rust-opt.md) measures both engines on
66 public projects and includes two additional MATLAB projects. The separate
[memory comparison](cpu-languages.md) isolates two changes on the branch.

## Memory follow-up with the accuracy fixes

The baseline for this pair is `a84395141`, including the C, Go and
JavaScript/TypeScript changes. Both builds used the same three trees listed
under Reproduction inputs and ran the standalone family engine in release mode, writing the
complete stream to disk. Each build ran Angular, Kubernetes and Linux in
sequence, first full and then fast. No compiler, test or output comparison
ran alongside these timed jobs. Apple’s `/usr/bin/time -l` measured wall
time and maximum RSS. Stage tracing was on for both binaries. Resident
indexing and the persistent cache were off. There was one observation per
build and workload in the first pass, with ordinary OS caching.

| Repository | Profile | Peak MiB | RSS change | Seconds | Time change | Symbols | Relations |
|---|---|---:|---:|---:|---:|---:|---:|
| linux | full | 5,136.3 → 4,795.9 | -6.6% | 194.62 → 192.34 | -1.2% | 4,955,886 | 10,017,665 |
| kubernetes | full | 1,141.8 → 1,046.3 | -8.4% | 55.00 → 50.98 | -7.3% | 271,636 | 1,489,868 |
| angular | full | 491.7 → 444.5 | -9.6% | 21.55 → 21.22 | -1.5% | 73,816 | 255,009 |
| linux | fast | 2,606.1 → 2,561.2 | -1.7% | 55.76 → 56.47 | +1.3% | 1,909,157 | 3,246,787 |
| kubernetes | fast | 688.9 → 679.5 | -1.4% | 22.23 → 22.78 | +2.5% | 271,630 | 693,670 |
| angular | fast | 267.5 → 272.9 | +2.0% | 18.95 → 19.07 | +0.6% | 73,816 | 159,206 |

All six NDJSON pairs matched byte for byte, including evidence, order,
diagnostics and summary. The Linux full output still reports 25,537
partial failures and labels completeness `unsafe`. The earlier measurements
in the original comparison predate the accuracy changes and have different output counts.

### Where memory went

The full engine previously retained a workspace set of relation hashes
through similarity analysis. On Linux, 4,955,886 definitions alone went
through this set. Definitions arrive grouped by file, so we can retire
that file's keys when the next file starts. Multi-producer relations
still use workspace-wide deduplication. Similarity and co-change have
their own relation types, so neither needs the linker's set.

The uncached similarity pass now drops source buffers as it consumes
them. It grows exact MinHash rows in 64 KiB pages, releases band scratch
before sorting and packs two 32-bit ordinals into one word when possible.
The cached pass still borrows the source. Both retain the same selection
order, scores and candidate budget.

Parallel flow analysis previously initialized Unicode-expanded regexes
even for ASCII bodies. Each pattern now builds only the variants it uses.
Non-ASCII text keeps the original Unicode rules. Mixed inputs can still
allocate both variants. Name buckets start at two pointers instead of
four, and inventories without TypeScript callers skip two per-file tables.
No worker limit changed. The changes were measured together, so the
individual allocation savings cannot be inferred from the RSS deltas.


We sampled resident bytes about every 200 ms and aligned them with the
engine's stage timings and the records reaching the output file. On Linux
the high point moved from similarity (5,134 MiB sampled) to relation
processing (4,796 MiB). Kubernetes showed the same shift. Angular already
used about 472 MiB before the original similarity pass. The candidate
needed about 443 MiB at that point. It still exceeds the earlier 403 MiB
measurement taken before parallel body preparation and the accuracy fixes.
Signature work masks account for at most 0.27 MiB on Angular, based on
its file and symbol counts. More than one allocation is live at the peak.

Full times retained the earlier indexing speed gains. Loading accounted
for 3.75 seconds of the 4.02-second Kubernetes difference. Its relation
pass took 30.11 and 30.07 seconds. Small timing differences should be
treated as inconclusive.

Nine isolated regressions passed, including a three-worker similarity
check across the page boundary and capture comparisons for ASCII,
Unicode and masked inputs. The 66-language fixture matched in both
profiles for fresh, cached, edited and truncated-cache snapshots.

### Fast profile with reversed order

We repeated only fast mode with the candidate first, then the baseline
for each repository. All three output comparisons again matched. Values
in both tables run from baseline to candidate regardless of execution order.

| Repository | Peak MiB | Seconds | Load seconds | Populate seconds | Relations seconds |
|---|---:|---:|---:|---:|---:|
| linux | 2,615.9 → 2,562.3 | 54.02 → 55.68 | 8.21 → 8.49 | 23.11 → 23.79 | 16.20 → 16.82 |
| kubernetes | 686.8 → 627.8 | 22.18 → 26.09 | 2.42 → 6.64 | 9.37 → 8.98 | 9.20 → 9.29 |
| angular | 273.1 → 274.9 | 20.07 → 19.93 | 0.50 → 0.68 | 0.98 → 0.97 | 17.12 → 17.20 |

Fast mode was slower on Linux and Kubernetes in both orders. Linux spent
0.88 and 0.68 extra seconds populating the inventory, before the changed
relation handling. On Kubernetes, input loading took 0.47 and 4.22 extra
seconds, respectively. The fast relation pass varied by −0.13 to +0.62
seconds on Linux and increased by about 0.1 seconds on the other trees.
Angular fast RSS increased slightly in both orders. These pairs do not
demonstrate an overall fast-mode speedup.

## Original comparison before the accuracy fixes

One paired run per repository and profile on an Intel Xeon W-3245 Mac.
The baseline is `0fbd00257`. The candidate includes shared function-body
preparation, batched signature work, concurrent import indexing and
parallel similarity sketches. The cache-only sketch retention change
`51058c796` landed during the build and is excluded from the measurements.
The later language accuracy changes are also excluded.

Both release binaries ran with `ENTIRE_GRAPH_NEXT=all` and
`--profile full` or `--profile fast` on the same local bare repositories.
Each process read Git objects, indexed, resolved and wrote the full NDJSON
stream to a regular file. No resident sidecar or persistent cache was requested.
Wall time and maximum RSS come from macOS `/usr/bin/time -l`. Jobs ran
serially. Filesystem caches were not flushed. Local compilation overlapped
part of the baseline and output comparison overlapped part of the candidate.
Small deltas from a single pair are inconclusive.

| Repository | Profile | Seconds | Time change | Peak MiB | RSS change | Symbols | Relations | Partial failures |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| linux | full | 277.33 → 189.42 | -31.7% | 5,078.0 → 5,163.2 | +1.7% | 4,955,886 | 10,007,850 | 25,537 |
| kubernetes | full | 64.58 → 56.50 | -12.5% | 1,132.6 → 1,173.0 | +3.6% | 271,636 | 1,487,920 | 44 |
| angular | full | 24.42 → 19.83 | -18.8% | 403.4 → 483.4 | +19.8% | 73,816 | 255,009 | 290 |
| linux | fast | 54.46 → 55.70 | +2.3% | 2,616.9 → 2,590.8 | -1.0% | 1,909,157 | 3,246,787 | 283 |
| kubernetes | fast | 22.16 → 23.48 | +6.0% | 696.1 → 689.8 | -0.9% | 271,630 | 693,670 | 44 |
| angular | fast | 19.42 → 19.13 | -1.5% | 270.3 → 268.4 | -0.7% | 73,816 | 159,206 | 290 |

The complete stream SHA-256 matched within each pair, including order,
evidence, diagnostics and the summary. Linux full still labels completeness
`unsafe`. Record parity cannot establish compiler accuracy.

Full indexing got faster at the cost of higher peak memory. In Linux full,
a six-second sampler saw about 4.75 GiB during call and signature binding
and 5.01 GiB near similarity processing. Parallel flow preparation also
increases live regex scratch and per-file state. The relative contribution
of these allocations to peak RSS has not been isolated. Fast indexing showed
no consistent speed gain.

## Reproduction inputs

The header contains the absolute repository path. Compare hashes between
binaries in the same location. A different local checkout path can change
the digest even with identical records elsewhere.

| Input | Git tree | Matching NDJSON SHA-256 |
|---|---|---|
| linux-full | `ac4266ccaf1cf79e8fb22ad3e0d86deac358ffb9` | `b376e006fdbd817f71bf16c8285a2f28f2601d92e2f5248f85aa4f70dcfb4182` |
| kubernetes-full | `7c62a5102920195221daaed651eed0427ca00a56` | `18297f077cd1b0665a7e46bac71f82db5a845bc3dcc600a1e700a347aee664e4` |
| angular-full | `56b4155f9c05f07ae8d98b5fb0fc4ee44e284548` | `7b4d202d0ceb9484f27870a3d7fc298c96158b5c68df6d9d8a893719a3bd5c02` |
| linux-fast | `ac4266ccaf1cf79e8fb22ad3e0d86deac358ffb9` | `6819b346ac7732233f0a70b96a2f1f732c19f6fd1ec524a6f5a7ca6e6d1f717a` |
| kubernetes-fast | `7c62a5102920195221daaed651eed0427ca00a56` | `5f98054ee6f4358d0220295d7dfe7709e94215527c3124c4159f0a308b39b126` |
| angular-fast | `56b4155f9c05f07ae8d98b5fb0fc4ee44e284548` | `95cdd5d4835b230991307566b5aee1b7927b016355460af428ce3bda633ef2c1` |

- before executable SHA-256 `1e1ece796f9801c1db6c1518cd33844e2e33220f01e9c258e389dba36a47d329`
- perf executable SHA-256 `df2b70dfa323434aac66d2b419e96f5608c9da0107da3c8b3153693d7344c34e`

## Small replay check

The [projection check](README.md#cpu-snapshot-and-replay-check) passed for
both profiles on the 66-language fixture. A second read reused 66 declarations
and 66 file resolutions. Renaming a Rust declaration reused 65 declarations
but forced a complete relink in this fixture. A repeat of that tree reused
all 66 again. Truncating the cache returned the complete cold result. The
standalone index and cache are opt-in. Sparse lookup hashing and independent
sketch reuse preserve conservative invalidation of shared inputs.
