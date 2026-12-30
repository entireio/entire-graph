# CPU indexing on local repository snapshots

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
