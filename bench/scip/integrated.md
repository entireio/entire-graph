# Phase 2 agent comparison

This screen compares the [RFD 0006](../../docs/adr/0006-reference-positions.md)
implementation at `a1d630940` against `main` at `87b41c928`, before the
review fixes and v2 omission note. Both builds reported version `dev` and
identity revision 37. The [Phase 1 large-repository study](large.md) used
earlier builds. Of those large repositories, only Prometheus was rerun here.
See [verification after review](#verification-after-review) for the
separate check of the v2 build.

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

## Verification after review

A separate check on 24 December 2026 UTC compared the same main build
with the reviewed host and companion (SHA-256 prefixes `b2d9d28d2ba5`
and `da2c51ee82a0`). The fixes affect measured exports, including the v2
omission note, duplicate and omitted positions and independent limits for
ordinary and asynchronous calls. The original timing tables above cover
`a1d630940`.

Set `AFTER` to the reviewed build and repeat the following commands using
the shell function and local inputs above. Each round alternated which
build ran first in every adjacent command pair.

```sh
out=$(mktemp -d)
compare_scip_builds --out "$out/repeated" --rounds 4 --focus cold_index \
    warm_query warm_def warm_neighbors warm_impact warm_context \
    verified_query edited_query scip
python3 -B bench/scip/large.py --smoke --before "$BEFORE" --after "$AFTER" \
    --sources "$SOURCES" --out "$out/prometheus"
compare_scip_builds --out "$out/repeat" --rounds 20 --focus warm_neighbors warm_impact
```

The 48 initial agent pairs and 60 additional warm pairs matched on
normalized JSON. All six cold index pairs matched on SQLite and total
cache bytes. Repeated used 1,359,872 and 1,434,770 bytes respectively,
Prometheus 93,851,648 and 98,156,467. Clean verification succeeded on
repeated. Prometheus again selected 384 files for an uncached worktree
snapshot on clean and edited inputs. The four separate SCIP pairs kept
457 definitions and emitted 604 → 1,649 references.

One-minute load during the initial pairs ranged from 26.99 to 71.91.
Both samples are too small to estimate tail latency reliably. For
example, Prometheus cold index p95 rose 21.9% while median CPU time
fell 0.9%. Its noise threshold was 32.6%. The tables use the same units
as the main screen.

### Repeated after review

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 4 | 2,046 → 1,989 | -2.7% | 2,743 → 2,675 | 2,036 → 1,977 | 36.9 → 36.2 | 1,153 |
| HEAD query | 4 | 1,698 → 1,774 | +4.5% | 2,335 → 2,138 | 1,634 → 1,685 | 26.4 → 26.5 | 13,062 |
| Definition | 4 | 731 → 722 | -1.3% | 850 → 861 | 697 → 684 | 19.0 → 19.4 | 1,422 |
| Incoming calls | 4 | 898 → 817 | -9.0% | 983 → 1,338 | 828 → 799 | 20.3 → 19.9 | 3,816 |
| Impact | 4 | 926 → 1,028 | +11.0% | 1,651 → 1,360 | 850 → 859 | 20.3 | 9,412 |
| Context | 4 | 676 → 708 | +4.8% | 888 → 839 | 651 → 674 | 19.5 | 4,178 |
| Clean query | 4 | 2,171 → 2,277 | +4.9% | 2,874 → 2,990 | 2,080 → 2,187 | 26.5 → 26.6 | 13,062 |
| Edited query | 4 | 3,075 → 3,247 | +5.6% | 3,364 → 4,077 | 2,977 → 2,994 | 35.3 | 13,160 |
| SCIP export | 4 | 864 → 851 | -1.5% | 922 → 987 | 862 → 906 | 36.1 → 36.3 | 235,136 → 317,234 |

### Prometheus after review

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cold index | 2 | 37,155 → 35,710 | -3.9% | 40,182 → 48,972 | 34,978 → 34,666 | 196.2 → 195.7 | 17,485 |
| HEAD query | 2 | 5,032 → 4,564 | -9.3% | 7,487 → 5,968 | 5,348 → 5,126 | 165.1 → 166.2 | 16,850 |
| Definition | 2 | 692 → 755 | +9.2% | 920 → 1,047 | 630 → 637 | 20.6 → 20.3 | 3,001 |
| Incoming calls | 2 | 972 → 793 | -18.5% | 1,080 → 1,054 | 887 → 733 | 22.6 → 22.1 | 9,193 → 9,192 |
| Impact | 2 | 849 → 1,151 | +35.5% | 1,141 → 1,418 | 762 → 915 | 25.2 → 25.5 | 15,944 → 15,946 |
| Context | 2 | 959 → 905 | -5.6% | 1,400 → 1,288 | 723 → 726 | 24.8 → 25.1 | 8,552 |
| Clean query | 2 | 20,392 → 14,568 | -28.6% | 26,095 → 16,275 | 22,255 → 18,192 | 102.4 → 103.5 | 16,793 → 16,792 |
| Edited query | 2 | 14,542 → 14,196 | -2.4% | 15,312 → 16,012 | 17,727 → 17,410 | 105.2 → 103.6 | 16,804 |

### Focused checks after review

Only the repeated fixture's incoming calls crossed a threshold, with
p95 up 36.1% against 31.2%. We also rechecked impact because its median
rose 11.0% on repeated and 35.5% on Prometheus. For the latter we reused
the two stores from the smoke test and alternated the same HEAD impact
command (`--symbol NewEngine --file promql/engine.go`) for 20 pairs.

| Command | Pairs | Wall ms | Δ | p95 ms | CPU ms | Peak MiB | Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Repeated incoming calls | 20 | 694 → 669 | -3.6% | 1,088 → 956 | 672 → 662 | 19.6 | 3,813 |
| Repeated impact | 20 | 697 → 647 | -7.2% | 1,059 → 1,235 | 686 → 641 | 20.0 → 20.2 | 9,409 |
| Prometheus impact | 20 | 595 → 600 | +0.9% | 880 → 760 | 601 → 599 | 25.1 | 15,944 |

No regression crossed the gates on these repeats. Incoming calls p95
fell 12.1%. Impact p95 on repeated was 16.6% higher against a 51.0%
threshold. The changing load and wide thresholds limit the size of the
effect we could detect.
