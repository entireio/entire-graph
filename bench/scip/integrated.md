# Phase 2 agent comparison

This screen compares the integrated [RFD 0006](../../docs/adr/0006-reference-positions.md)
implementation at `a1d630940` against `main` at `87b41c928`. Both binaries
reported version `dev` and identity revision 37. The [Phase 1 large-repository
study](large.md) used earlier builds. Of those large repositories, only
Prometheus was rerun here.

**No agent regression reproduced.** All 198 measured agent pairs matched
on normalized JSON, including 60 focused repeat pairs. All 12 cold index
pairs matched on SQLite and total cache bytes. The 10 separate SCIP export
pairs exercise site collection. Ordinary agent commands keep it off.

On 24 December 2026 UTC the shared 32-thread Intel Mac ran macOS 26.6.2.
One-minute load varied from 9.58 to 50.66 in the main screen and from
6.76 to 9.91 during repeats. Differences across batches may reflect
machine load. These samples do not establish a speedup or zero overhead.

## Reproduce

Use the [fixture setup and gates](README.md#method-and-gates) with
`BEFORE` and `AFTER` pointing to release build directories. Set `SOURCES`
to the directory containing the local [pinned Prometheus checkout](large.md#reproduce).
The measured host and companion SHA-256 prefixes were `176ed0b9fd0b` and
`90e8f3c0f353` before, `2a831d1ecfe7` and `4cfa9c73313c` after.

```sh
out=$(mktemp -d)
compare_scip_builds() {
    python3 -B bench/scip/compare.py --before "$BEFORE" --after "$AFTER" "$@"
}
compare_scip_builds --out "$out/repeated"
compare_scip_builds --out "$out/medium" --medium --focus cold_index warm_query warm_def \
    warm_neighbors warm_impact warm_context verified_query edited_query scip
python3 -B bench/scip/large.py --smoke --before "$BEFORE" --after "$AFTER" \
    --sources "$SOURCES" --out "$out/prometheus"
compare_scip_builds --out "$out/repeat" --rounds 20 --focus warm_context verified_query
compare_scip_builds --out "$out/medium-repeat" --medium --rounds 20 --focus verified_query
```

Run commands individually. The [small and medium runner](compare.py)
returns nonzero on a flag. Inspect each `summary.json` before continuing.
The repeated-call fixture alternates which build runs first over four
rounds (reference, candidate, candidate, reference). Medium,
Prometheus and focused repeats alternate adjacent pairs per command.
Cold indexes start with empty Graph caches. The OS file cache stays warm.

## Main screen

The main screen comprised 138 agent pairs. Compare JSON within a pair
after stripping timing fields at the top level and in `stats`. Output
paths can differ across batches. Keep the original response sizes.

| Fixture | Index pairs | SQLite bytes | Total cache bytes |
|---|---:|---:|---:|
| Repeated | 6 | 1,359,872 | 1,434,769 |
| Medium | 4 | 14,467,072 | 15,274,042 |
| Prometheus | 2 | 93,851,648 | 98,156,516 |

The first two fixtures verified clean cache hits. Both builds indexed
1,489 files on Prometheus, including one partial file. Both clean and
edited Prometheus queries fell back to an uncached snapshot of 384 files.
The two-pair smoke test showed an 8.7% increase in cold-index wall time
against a 39.0% noise threshold. Such a small sample cannot rule out a
smaller regression.

Tables show main → candidate, or one value when equal after rounding.
Wall, CPU, peak RSS and raw response bytes are medians. Δ compares wall
medians. CPU includes user and system time. Peak RSS from `wait4` does
not measure combined host and companion memory. Main-screen p95 is the
maximum. The focused 20-pair repeats use the second-slowest observation.

### Repeated

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 6 | 1,933 → 1,597 | -17.4% | 2,456 → 2,134 | 2,033 → 1,705 | 34.8 → 33.3 | 1,151 |
| HEAD query | 12 | 1,769 → 1,423 | -19.6% | 2,399 → 2,176 | 1,745 → 1,448 | 26.1 | 13,060 → 13,059 |
| Definition | 12 | 715 → 718 | +0.3% | 1,000 → 978 | 711 → 667 | 19.1 | 1,420 |
| Incoming calls | 12 | 788 → 718 | -8.9% | 1,116 → 1,073 | 774 → 717 | 19.7 | 3,814 |
| Impact | 12 | 839 → 756 | -10.0% | 1,030 → 1,043 | 813 → 753 | 20.2 → 20.3 | 9,410 → 9,409 |
| Context | 12 | 628 → 582 | -7.4% | 816 → 1,848 | 601 → 580 | 19.4 | 4,178 |
| Clean query | 12 | 2,039 → 1,991 | -2.4% | 2,979 → 4,933 | 2,015 → 1,941 | 26.8 → 26.5 | 13,060 |
| Edited query | 12 | 2,795 → 2,839 | +1.5% | 4,682 → 4,036 | 2,802 → 2,814 | 34.1 → 32.5 | 13,158 |
| SCIP export | 6 | 837 → 729 | -12.9% | 902 → 1,338 | 911 → 798 | 34.7 → 36.1 | 235,134 → 317,232 |

### Medium

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 4 | 6,863 → 6,789 | -1.1% | 8,394 → 10,637 | 7,648 → 7,082 | 86.2 → 84.2 | 1,256 |
| HEAD query | 4 | 2,758 → 2,689 | -2.5% | 3,410 → 3,207 | 2,848 → 2,778 | 51.8 → 51.1 | 13,499 |
| Definition | 4 | 884 → 920 | +4.1% | 1,104 → 1,049 | 878 → 902 | 20.1 → 19.7 | 1,521 |
| Incoming calls | 4 | 1,077 → 966 | -10.3% | 1,173 → 1,158 | 1,036 → 976 | 20.5 → 20.1 | 3,920 |
| Impact | 4 | 928 → 903 | -2.6% | 1,084 → 1,174 | 937 → 914 | 20.8 → 21.1 | 9,516 |
| Context | 4 | 780 → 764 | -2.0% | 997 → 845 | 787 → 756 | 24.1 → 23.8 | 4,178 |
| Clean query | 4 | 2,921 → 3,185 | +9.1% | 3,020 → 3,696 | 3,107 → 3,223 | 51.5 → 49.3 | 13,499 |
| Edited query | 4 | 8,218 → 7,404 | -9.9% | 10,298 → 10,327 | 8,306 → 7,581 | 87.5 → 86.6 | 13,697 |
| SCIP export | 4 | 4,684 → 5,579 | +19.1% | 5,598 → 9,017 | 5,127 → 5,966 | 85.1 → 89.6 | 2,559,385 → 2,707,557 |

### Prometheus

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 2 | 20,173 → 21,934 | +8.7% | 22,138 → 25,878 | 26,208 → 28,488 | 187.7 → 192.4 | 17,483 |
| HEAD query | 2 | 3,207 → 3,150 | -1.8% | 4,091 → 3,946 | 4,371 → 4,339 | 160.4 → 154.5 | 16,848 |
| Definition | 2 | 507 → 484 | -4.5% | 592 → 544 | 507 → 484 | 20.5 → 20.2 | 2,999 |
| Incoming calls | 2 | 510 → 498 | -2.2% | 539 → 516 | 519 → 498 | 22.2 → 22.6 | 9,190 |
| Impact | 2 | 503 | +0.0% | 519 | 506 → 508 | 25.1 | 15,942 |
| Context | 2 | 549 → 597 | +8.8% | 647 → 729 | 566 → 618 | 25.1 → 25.4 | 8,551 |
| Clean query | 2 | 14,388 → 12,608 | -12.4% | 17,304 → 14,134 | 17,988 → 15,874 | 102.6 → 101.1 | 16,790 |
| Edited query | 2 | 11,445 → 11,062 | -3.3% | 11,899 → 11,168 | 14,343 → 13,978 | 98.8 → 98.0 | 16,801 |

### Export costs

The separate SCIP commands emitted 604 → 1,649 references on the repeated
fixture and 9,363 → 10,890 on medium. Definition counts stayed at 457 and
4,190 respectively. Median export time moved in opposite directions across
the two fixtures. See the [single-file export profile](profile.md) for
instrumented stage costs and the truncation limit.

## Focused repeats

Three agent p95 measurements crossed their thresholds. On the repeated
fixture, the two outliers occurred consecutively in round nine. Context
p95 rose 126.6% against a 45.2% threshold. Verified clean-query p95 rose
65.6% against 37.1%. Medium clean-query p95 rose 22.4% against 15%.
Each affected command was rerun in 20 fresh adjacent pairs.

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Repeated context | 20 | 450 → 446 | -0.8% | 479 → 532 | 451 → 446 | 19.2 → 19.3 | 4,178 |
| Repeated clean query | 20 | 1,453 → 1,471 | +1.3% | 1,664 → 1,552 | 1,446 → 1,457 | 26.4 | 13,058 |
| Medium clean query | 20 | 2,171 → 2,153 | -0.8% | 2,346 → 2,350 | 2,311 → 2,299 | 51.9 → 51.5 | 13,506 |

All three repeats stayed within the median, p95 and memory thresholds.
Context p95 was still 11.2% higher, below the 15% floor. Clean query
p95 changed by −6.7% on repeated calls and +0.2% on medium. No single
cause was isolated for the earlier spikes.
