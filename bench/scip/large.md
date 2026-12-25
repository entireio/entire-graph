# Phase 1 large-repository agent results

[Phase 1 of RFD 0006](../../docs/adr/0006-reference-positions.md#phase-1-agent-performance-on-large-repositories)
changed full Rust-backed SCIP exports. This test measures ordinary agent
commands with site collection disabled. It covers one symbol and one edit
per project. No export ran during these comparisons.

On 24 December 2026, all 254 pairs returned identical normalized JSON.
Every cold index pair matched on SQLite store and total cache bytes.
Each flagged workload cleared its thresholds on 20 fresh pairs. These
observations cannot establish zero overhead, or speak for the default
fast query profile, other hardware or later phases.

## Reproduce

Use the [same build setup and thresholds](README.md#method-and-gates)
as the smaller screen. The reference binaries came from `99c926c124d4`.
The frozen pre-commit candidate was the Phase 1 build for `67838a3c53cc`.
Both reported version `dev`, identity revision 34. Their SHA-256 digests
identify the exact measured artifacts.

| Build | Go host | Rust companion |
|---|---|---|
| Reference | `290e51cc0396f96f4743e2d6cbdd79d88a1274053f915a0db04f1420c445a9af` | `5a68e3676b0fd0e9556a6eaa798f664e37efca17527413dee218313471bf92fb` |
| Phase 1 | `572d82dd79915795059c140791363e3d3bcc0620bab7b395ff720f500105ec15` | `2a7aa2d6a764838503626ef315a7e82e89280cacd2f82d27ad552be12fbd77bf` |

Set `BEFORE` and `AFTER` to directories containing the matching host and
companion pairs. Under `SOURCES` provide local Git repositories named
`django`, `tidb` and `prometheus` with the [locked commits](../repos.lock.json).
From the Graph source root, replay the 508 invocations with the
[large-repository runner](large.py). Allow about 90 minutes on comparable
hardware. The runner writes local manifests, measurements and summaries.
Inspect the flags in each final `summary.json` even when the runner exits
successfully. Keep per-invocation output local.

```sh
out=$(mktemp -d)
python3 -B bench/scip/large.py --before "$BEFORE" --after "$AFTER" \
    --sources "$SOURCES" --out "$out/large"
```

The runner uses shallow local copies at the pinned commits. Co-change
history is limited to one commit. Adjacent pairs alternate the first
build each round. Each command starts a fresh process with `GOMAXPROCS=4`.
Cold indexes start with empty, isolated Graph caches and warm OS file
caches. All queries use the full profile. Warm commands use committed
data. The two worktree queries run first clean, then with a body edit
verified in the returned snippet and reverted immediately.

## Indexed inputs and storage

| Project | Pin | Symbol | Tracked paths | Indexed files | Indexed lines | SQLite bytes | Total cache bytes |
|---|---|---|---:|---:|---:|---:|---:|
| Django | `cf889381ffec` | `_filter_or_exclude` | 7,066 | 3,500 | 543,806 | 169,680,896 | 177,379,042 |
| TiDB | `a173f34d4757` | `ParseOneStmt` | 7,492 | 5,692 | 2,004,587 | 507,170,816 | 530,842,113 |
| Prometheus | `a718c789d799` | `NewEngine` | 1,635 | 1,489 | 504,329 | 93,806,592 | 98,109,064 |

Indexed lines sum SQLite file records, including non-code formats. The
full index has no query selection cap. Eligibility excludes many paths,
including 2,537 Django translation files and 827 TiDB `.bazel` files.
Both builds reported the same partial files. Django had three parse
errors. TiDB had 185 (182 SQL), 17 minified skips and one oversized file.
Prometheus had one oversized file. Snippet budgets shortened six, seven
and six HEAD query snippets respectively. TiDB also truncated definition,
incoming calls and context relations.

## Main screen

Each cell shows reference → Phase 1, or one value when equal after rounding.
Wall, CPU, peak RSS and raw JSON sizes are medians. Δ compares wall medians.
CPU includes user and system time. The OS `wait4` high-water mark cannot
measure simultaneous host and engine memory. JSON comparisons strip
top-level and stats timing fields. Raw byte lengths include those fields.

For fewer than 20 pairs the nearest-rank p95 is the maximum. The shared
macOS x86-64 machine had 32 logical CPUs. One-minute load readings ranged
from 3.46 to 102.62. TiDB cold indexing took 58.25 → 58.93 seconds in
the first pair and 196.95 → 188.86 in the reversed pair under heavy load.
All samples were retained. The within-pair median cold-index changes were
−0.5% Django, +0.8% TiDB and +2.1% Prometheus.

### Django

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 4 | 30,029 → 26,114 | -13.0% | 34,607 → 40,924 | 38,411 → 33,209 | 248.8 → 248.6 | 3,259 |
| Query | 4 | 3,770 → 2,967 | -21.3% | 6,666 → 4,267 | 6,116 → 4,705 | 142.8 → 143.2 | 12,529 |
| Definition | 4 | 486 → 475 | -2.2% | 513 → 553 | 496 → 472 | 24.7 → 24.6 | 3,662 |
| Incoming calls | 4 | 515 → 528 | +2.6% | 638 → 659 | 520 → 539 | 25.2 → 25.1 | 6,261 |
| Impact | 4 | 532 → 563 | +6.0% | 596 → 757 | 542 → 578 | 26.3 → 26.0 | 13,350 |
| Context | 4 | 574 → 620 | +8.1% | 801 → 834 | 579 → 595 | 24.9 → 25.2 | 4,054 |
| Clean worktree | 2 | 73,125 → 68,535 | -6.3% | 76,905 → 71,478 | 83,513 → 78,631 | 86.5 → 85.7 | 11,826 |
| Edited worktree | 2 | 74,273 → 58,421 | -21.3% | 92,095 → 61,909 | 79,782 → 67,650 | 83.5 → 85.8 | 11,811 |

### TiDB

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 4 | 63,639 → 64,930 | +2.0% | 196,950 → 188,864 | 98,532 → 99,874 | 814.4 → 711.2 | 85,238 |
| Query | 4 | 9,468 → 7,969 | -15.8% | 22,420 → 25,898 | 13,755 → 13,067 | 639.4 → 613.6 | 97,172 → 97,171 |
| Definition | 4 | 450 → 455 | +1.0% | 959 → 891 | 457 → 463 | 27.3 | 3,014 |
| Incoming calls | 4 | 539 → 536 | -0.6% | 1,184 → 1,183 | 550 | 30.0 → 30.2 | 100,578 |
| Impact | 4 | 546 → 547 | +0.3% | 1,227 → 1,274 | 559 | 31.8 → 31.3 | 102,471 |
| Context | 4 | 676 → 678 | +0.2% | 1,335 → 1,931 | 750 → 753 | 31.7 | 41,876 |
| Clean worktree | 2 | 48,627 → 54,896 | +12.9% | 65,729 → 77,877 | 62,936 → 65,957 | 215.1 → 214.0 | 14,253 |
| Edited worktree | 2 | 39,560 → 35,393 | -10.5% | 46,867 → 37,945 | 55,509 → 50,800 | 219.6 → 213.6 | 14,252 |

### Prometheus

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 4 | 13,588 → 13,807 | +1.6% | 18,098 → 19,003 | 19,410 → 19,732 | 187.8 → 190.1 | 2,770 |
| Query | 4 | 2,551 → 2,858 | +12.0% | 3,936 → 4,273 | 3,641 → 3,975 | 161.1 → 159.3 | 16,844 |
| Definition | 4 | 497 → 490 | -1.6% | 779 → 752 | 500 → 494 | 20.3 → 20.1 | 2,994 |
| Incoming calls | 4 | 545 → 549 | +0.6% | 792 → 773 | 553 → 554 | 22.0 | 9,185 |
| Impact | 4 | 537 → 517 | -3.7% | 761 → 783 | 537 → 528 | 24.9 → 25.1 | 15,937 |
| Context | 4 | 481 → 461 | -4.2% | 677 → 683 | 500 → 475 | 25.1 → 25.0 | 8,551 |
| Clean worktree | 4 | 9,311 → 8,996 | -3.4% | 13,150 → 10,950 | 12,498 → 12,076 | 101.3 → 99.7 | 16,784 → 16,783 |
| Edited worktree | 4 | 9,445 → 9,815 | +3.9% | 12,187 → 16,953 | 12,552 → 13,030 | 102.3 → 101.5 | 16,795 |

## Repeat measurements

Django impact, TiDB context and Prometheus edited-query p95 rose 27.1%,
44.7% and 39.1%, above thresholds of 15%, 15% and 37.7%. The corresponding
20-pair retests use the second-slowest observation for p95. Additional
checks covered shifts in other medians, including Prometheus HEAD query.

A clean checkout fell back to an uncached worktree snapshot selecting 384
files on each project. TiDB clean latency first rose 12.9% under high
variability, then rose 12.7% across two extra pairs, crossing median,
p95 and RSS thresholds in that second batch. In the 20-pair confirmation,
ten candidate calls were faster and ten slower. The median within-pair
change was −0.05% overall, −1.0% with the reference first and +0.5% with
the candidate first. All three flags cleared.

| Project | Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Django | Incoming calls | 20 | 520 → 516 | -0.8% | 664 → 655 | 528 → 522 | 24.8 → 25.0 | 6,261 |
| Django | Impact | 20 | 527 → 521 | -1.1% | 688 → 661 | 534 → 525 | 26.1 | 13,350 |
| Django | Context | 20 | 519 → 525 | +1.3% | 598 → 599 | 555 → 556 | 24.8 | 4,054 |
| TiDB | Context | 20 | 717 → 726 | +1.2% | 943 → 950 | 806 → 812 | 31.8 | 41,876 |
| TiDB | Clean worktree | 2 | 31,488 → 35,493 | +12.7% | 32,314 → 40,175 | 46,919 → 51,895 | 201.5 → 213.7 | 14,252 |
| TiDB | Clean worktree | 20 | 34,816 → 34,620 | -0.6% | 43,832 → 41,788 | 49,608 → 49,358 | 212.7 → 213.4 | 14,252 |
| Prometheus | Query | 12 | 2,380 → 2,359 | -0.9% | 2,551 → 2,483 | 3,344 → 3,341 | 158.4 → 158.9 | 16,843 |
| Prometheus | Edited worktree | 20 | 9,469 → 9,564 | +1.0% | 14,359 → 11,999 | 12,441 → 12,660 | 103.0 → 99.3 | 16,794 |

## Separate Prometheus policy experiments

Including `SECURITY-INSIGHTS.yml` explicitly removed the ignored-source
warning. The clean query still fell back. Also excluding `web/ui/` and
`tsdb/testdata/20kseries.json` yielded 1,180 indexed files, a verified
hit and a worktree edit that reparsed one file and reused 355. Changing
several inputs together cannot isolate the cause of the original fallback.

The subset cold index crossed median and p95 thresholds over two pairs.
The 20-pair repeat showed +1.0% median and +12.3% p95, both below the
20.1% noise threshold. Only two pairs measured verified reuse.

| Policy | Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Include | Cold index | 2 | 12,950 | +0.0% | 12,967 → 12,962 | 18,665 → 18,664 | 184.2 → 188.3 | 2,770 |
| Include | Clean worktree | 2 | 9,338 → 9,350 | +0.1% | 9,340 → 9,402 | 12,129 → 12,175 | 99.1 → 100.8 | 16,203 |
| Include | Edited worktree | 2 | 9,371 → 9,349 | -0.2% | 9,438 → 9,411 | 12,197 → 12,146 | 98.0 → 96.9 | 16,214 |
| Subset | Cold index | 2 | 12,171 → 13,083 | +7.5% | 12,357 → 14,226 | 17,832 → 19,227 | 162.5 → 165.2 | 1,920 |
| Subset | Clean worktree | 2 | 4,848 → 4,545 | -6.2% | 5,344 → 4,728 | 5,783 → 5,489 | 141.4 → 145.7 | 15,995 |
| Subset | Edited worktree | 2 | 15,196 → 15,501 | +2.0% | 17,010 → 18,320 | 17,924 → 18,327 | 179.5 → 170.4 | 16,063 |
| Subset | Cold index | 20 | 12,843 → 12,969 | +1.0% | 17,096 → 19,197 | 18,867 → 18,735 | 165.3 → 165.1 | 1,920 |
