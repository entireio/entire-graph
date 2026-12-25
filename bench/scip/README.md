# Agent performance during SCIP changes

[Phase 1 of RFD 0006](../../docs/adr/0006-reference-positions.md) confines site collection to
full SCIP exports. This local screen compares ordinary agent commands with collection off
and reports the SCIP export separately.

The results below describe Phase 1. Related measurements cover
[254 pairs on Django, TiDB and Prometheus](large.md), the
[Phase 2 comparison of 198 agent pairs](integrated.md), the
[Phase 2 full SCIP export cost](profile.md) and the
[Phase 3 annotation experiment](agent_sites.md). The annotation timings
exclude graph lookup and rendering.

## Reproduce

Use Linux or macOS, Python 3.9+, Git and a checkout containing `99c926c124d4`.
Build the reference and candidate in separate worktrees with the same release recipe,
toolchains and provider version. Keep each `entire-graph` beside its own `standalone-graph`.
The pre-change reference used the binaries from `99c926c124d4`. The RFD branch at
`9df97e8f6` differed only in two Markdown files and has identical benchmark inputs.

Run from the repository root with `BEFORE` and `AFTER` pointing to the two build
directories. Avoid competing builds and CPU-intensive tasks.

```sh
python3 -B -m unittest discover -s bench/scip
out=$(mktemp -d)
python3 bench/scip/compare.py --before "$BEFORE" --after "$AFTER" --out "$out/repeated"
python3 bench/scip/compare.py --before "$BEFORE" --after "$AFTER" --out "$out/medium" --medium
python3 -B bench/scip/sample_memory.py --before "$BEFORE" --after "$AFTER" \
    --medium-run "$out/medium" > "$out/scip-memory.ndjson"
```

Each comparison creates a fresh directory with a manifest (fixture commit, machine and
binary hashes), per-process measurements in `runs.ndjson`, and `summary.json` with
medians, median absolute deviations (MAD), nearest-rank p95s and flags. A nonzero
exit means a measurement failed or a flag needs investigation. Use a new output
directory for a repeat. Keep the raw artifacts local.

## Method and gates

- Both builds use the same isolated Git fixture, separate caches, an isolated home,
  `GOMAXPROCS=4`, and a fresh process per command. Identical pairs are rejected.
  The candidate's SCIP note must report measured references by language and family,
  and the breakdown must sum to the emitted reference count.
  Cold index means a fresh Graph cache. OS file caches remain warm.
- The repeated-call fixture has six real files plus 1,024 direct calls to one
  function. Run 12 rounds, indexing and exporting only on even rounds starting
  from zero. Over each block of four rounds the first build is the reference,
  candidate, candidate, then reference. This balances all warm commands and
  alternates which build goes first for cold indexes and exports. The medium
  fixture has 57 real Go and Rust files (about 72k lines). Run four rounds,
  alternating build order and including cold index and export in every round.
- Warm lookups use JSON and the full profile on HEAD. Query again against the clean
  worktree, then change a function body and require a worktree result. Revert that edit
  before the next command. Verify hits, misses, context availability and ordinary
  response hashes after stripping timing fields. Cache sizes include the SQLite store.
- Screen median wall time and median per-run peak RSS for increases over the larger
  of 5% or four times the reference MAD divided by the reference median. For p95
  wall time use a 15% floor. Check any cache or store growth. Investigate outliers and
  block reproducible regressions. For a flagged tail rerun with at least 20 samples
  (`--rounds 40` for repeated cold index, `--rounds 20` for medium). With the default
  sample counts p95 is the maximum and a poor estimate of the true tail.
- Wall time includes process launch and I/O. The RSS value comes from `wait4` on the
  CLI process. Descendant accounting varies by OS. This does not measure simultaneous
  host plus companion peak memory or isolate the Rust scanner. The two small local
  fixtures do not establish performance on large repositories or replace the
  [pinned benchmark suite](../README.md).

The optional final command runs four more pairs of medium SCIP exports. It
samples host and direct companion RSS with `ps`, waiting 50 ms between polls,
and reports the largest observed sum at a single sample. Shared pages may be
counted twice and short peaks may be missed. Check each run's longest gap.
First and last companion observations only approximate its lifetime. They cannot
separate scanning, resolution, transfer, decoding and encoding. Sampling overhead
and discarding stdout make these runs unsuitable for the timing gates.

## Baseline before implementation

Median wall time in milliseconds on macOS x86-64. This initial unpaired run established
noise before editing production code. Use the paired run for the regression screen.

| Command | Repeated | Medium |
|---|---:|---:|
| Cold full index | 1,016 | 3,747 |
| Warm query | 1,095 | 1,663 |
| Warm def | 474 | 582 |
| Warm neighbors | 542 | 673 |
| Warm impact | 545 | 675 |
| Warm context | 435 | 522 |
| Verified worktree query | 1,439 | 2,058 |
| Edited worktree query | 1,996 | 4,210 |
| Full SCIP export | 428 | 2,551 |

Median index peak RSS was 28.4 and 76.7 MiB respectively. The two caches used
1,434,766 and 15,274,114 bytes, including stores of 1,359,872 and 14,467,072 bytes.

## Paired Phase 1 results

The first screen ran on macOS x86-64 with 32 logical cores. Other Go and Rust
jobs were active. The one-minute load average was 17.45 at the start, 12.76
between fixtures and 20.26 after the medium run. Each cell shows reference →
candidate, or one value when equal after rounding. Peak RSS and raw response
size are medians. The p95 column is the sample maximum here.

Both builds produced identical normalized agent responses in every pair.
Both caches used 1,434,774 bytes on the repeated fixture and 15,274,085 bytes
on medium. Store sizes matched the initial baseline.

### Repeated fixture

| Command | Median ms | p95 ms | Peak MiB | Response bytes |
|---|---:|---:|---:|---:|
| Cold full index | 1,012 → 1,004 | 1,119 → 1,122 | 27.6 → 27.9 | 1,092 |
| Warm query | 1,094 → 1,110 | 1,368 → 1,592 | 25.8 | 13,055 |
| Warm def | 485 → 481 | 725 → 591 | 18.8 → 18.9 | 1,416 |
| Warm neighbors | 551 → 553 | 699 → 601 | 19.5 → 19.7 | 3,809 |
| Warm impact | 554 → 551 | 721 → 633 | 20.0 → 19.9 | 9,405 |
| Warm context | 439 → 451 | 556 → 467 | 19.3 | 4,178 |
| Verified worktree query | 1,507 → 1,435 | 1,952 → 1,900 | 26.6 → 26.2 | 13,056 |
| Edited worktree query | 1,990 → 1,984 | 2,664 → 2,844 | 26.8 → 26.9 | 13,154 |
| Full SCIP export | 425 → 418 | 457 → 670 | 28.2 → 28.6 | 235,130 → 284,568 |

### Medium fixture

| Command | Median ms | p95 ms | Peak MiB | Response bytes |
|---|---:|---:|---:|---:|
| Cold full index | 3,781 → 4,056 | 3,827 → 6,412 | 74.5 → 78.7 | 1,198 |
| Warm query | 1,744 → 1,917 | 2,034 → 3,157 | 51.5 → 52.6 | 13,495 |
| Warm def | 604 → 715 | 611 → 966 | 19.8 → 19.6 | 1,517 |
| Warm neighbors | 700 → 801 | 1,061 → 1,098 | 20.2 | 3,915 → 3,916 |
| Warm impact | 723 → 788 | 818 → 1,043 | 20.2 → 20.6 | 9,512 |
| Warm context | 555 → 627 | 598 → 659 | 23.5 → 23.4 | 4,178 |
| Verified worktree query | 2,089 → 2,721 | 2,347 → 2,759 | 51.1 → 49.2 | 13,495 |
| Edited worktree query | 4,247 → 5,251 | 4,766 → 7,017 | 73.2 → 81.7 | 13,693 |
| Full SCIP export | 2,568 → 2,848 | 2,880 → 3,490 | 76.9 → 79.6 | 2,559,381 → 1,994,386 |

### Flags and focused repeats

One repeated-fixture warm query reached 1,592 ms, immediately after a 670 ms
SCIP export. Its p95 rose 16.4%, above the 15% gate. On medium, every agent
command flagged. Median time crossed the threshold for all except impact.
Cold index, query, def, impact and both worktree queries also crossed the p95
threshold. Both cold index and edited query crossed the peak RSS threshold.

For the repeats, run the two builds back to back for each command, reversing
the order every round. Reuse the same isolated warm stores, replacing them on
each cold index. The CPU column reports median user plus system time from
`wait4`, with the same OS accounting limitations as peak RSS.

| Fixture | Command | Pairs | Median ms | p95 ms | CPU ms | Peak MiB |
|---|---|---:|---:|---:|---:|---:|
| Repeated | Warm query | 20 | 1,148 → 1,147 | 1,665 → 1,473 | 1,155 → 1,156 | 25.9 → 26.2 |
| Repeated | Full SCIP export | 20 | 429 → 443 | 645 → 610 | 497 → 530 | 28.1 → 29.0 |
| Medium | Cold full index | 20 | 4,000 → 3,960 | 5,469 → 4,649 | 4,544 → 4,551 | 78.2 → 79.3 |
| Medium | Warm query | 20 | 1,835 → 1,762 | 2,222 → 2,143 | 1,982 → 1,931 | 51.1 → 51.4 |
| Medium | Warm def | 20 | 612 | 857 → 883 | 621 → 619 | 19.8 |
| Medium | Warm impact | 20 | 716 → 733 | 846 → 839 | 723 → 739 | 20.5 → 20.4 |
| Medium | Verified worktree query | 20 | 2,175 → 2,199 | 2,575 → 2,644 | 2,326 → 2,323 | 51.5 → 52.1 |
| Medium | Edited worktree query | 20 | 4,297 → 4,267 | 5,256 → 5,181 | 4,580 → 4,562 | 76.6 → 74.9 |
| Medium | Warm neighbors | 12 | 672 → 673 | 686 → 691 | 677 | 20.0 |
| Medium | Warm context | 12 | 521 → 523 | 544 → 532 | 531 → 532 | 23.5 → 23.6 |

No agent flag reproduced. Across the agent retests, the largest increases
in median wall time, p95 and median peak RSS were 2.4%, 3.0% and 1.4%
respectively. Median CPU rose at most 2.3%. The within-pair median wall
change ranged from −1.2% to +2.7%. Individual pairs varied widely. For
example, the cold index candidate ranged from 30% faster to 31% slower.
One-minute load ranged from 6.58 to 22.28 during the medium tail repeats.
System swap counters did not change between snapshots. The results do
not exclude a small regression or predict large-repository performance.

To reproduce the focused schedule, run the following with fresh output
directories. The original repeats reused the completed fixture and caches.
`--focus` recreates the fixture and primes both stores outside the timed
pairs when needed. Every selected command runs in every round, including
SCIP. With 20 pairs, p95 is the second-slowest sample in each build.

```sh
python3 -B bench/scip/compare.py --before "$BEFORE" --after "$AFTER" \
    --out "$out/repeated-focus" --rounds 20 --focus warm_query scip
python3 -B bench/scip/compare.py --before "$BEFORE" --after "$AFTER" \
    --out "$out/medium-tail" --medium --rounds 20 \
    --focus cold_index edited_query verified_query warm_def warm_impact warm_query
python3 -B bench/scip/compare.py --before "$BEFORE" --after "$AFTER" \
    --out "$out/medium-median" --medium --rounds 12 --focus warm_context warm_neighbors
```

### SCIP tradeoff

Repeated direct calls raised the reference count from 604 to 1,312 and the
index grew 21%. In the medium fixture the reference count fell from 9,363 to
3,318 and the index shrank 22%. This is consistent with omitting unmeasured
locations. Neither count measures correctness. Definition counts stayed at
457 and 4,190 respectively.

In the four separate medium export pairs, median sampled peaks were
39.0 → 41.3 MiB for the host, 72.3 → 73.6 MiB for the companion and
109.4 → 110.6 MiB for the largest simultaneous sum. The companion was
visible in 16–17 samples per run. The longest gap was 184 ms. Its median
first and last sightings were 280 and 2,353 ms for the reference, 278 and
2,459 ms for the candidate. This sampling pass cannot isolate stage
timings or pipe bytes. The [separate Phase 2 profile](profile.md)
measures both and reports memory on a file with 32,768 calls on one
edge. The 4,096-site cap applies per edge, so that test cannot bound
peak memory across an entire repository.
