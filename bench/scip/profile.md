# Full SCIP export on one large file

This [RFD 0006](../../docs/adr/0006-reference-positions.md) stress test gives one
Go call edge 32,768 repeated calls in 884,785 source bytes. The baseline
exported one reference covering the caller. Measured export kept the first
4,096 exact references and accounted for the remaining 28,672 as truncated.
All 4,096 decoded occurrences named the target function at the expected line
and UTF-8 byte columns `[1, 7)`. Both builds emitted two definitions. This tests the
per-edge cap. It does not bound total memory across many distinct edges.

## Results

The full SCIP export took about 12% longer on this fixture. Scanning
accounted for the largest difference in the instrumented runs. The private
response grew by 63,560 bytes, and the index grew by 315,192 bytes as each
retained occurrence carried the target's SCIP symbol.

| Median by pass | Baseline | Candidate |
|---|---:|---:|
| Release wall time (ms) | 912.8 | 1,024.1 |
| Release SCIP bytes | 564 | 315,756 |
| Memory, sampled host peak (MiB) | 18.4 | 18.2 |
| Memory, companion peak (MiB) | 61.4 | 66.3 |
| Stages, Go → Rust bytes | 885,007 | 885,025 |
| Stages, Rust → Go bytes | 2,101 | 65,661 |
| Stages, host pipe writes (ms) | 1.32 | 1.18 |
| Stages, scanning (ms) | 558.95 | 695.33 |
| Stages, resolution (ms) | 84.98 | 90.59 |
| Stages, response output (ms) | 0.07 | 0.39 |
| Stages, host pipe reads including wait (ms) | 652.94 | 791.38 |
| Stages, JSON decoding (ms) | 0.52 | 4.12 |
| Stages, SCIP encoding (ms) | 0.76 | 7.55 |

Release wall times ranged from 893 to 937 ms for the baseline and 985 to
1,284 ms for the candidate. The largest individual companion peaks were
66.6 and 72.8 MiB. Host peaks came from 26–46 samples per export.

On 24 December 2026 UTC, four alternating pairs per pass ran on a shared
Intel Xeon W-3245 Mac with macOS 26.6.2, Go 1.27.5, Rust 1.100.1 and
`GOMAXPROCS=4`. Other test suites were active. One-minute load ranged
from 29.2 to 32.8 during release runs. These numbers describe time and
memory costs for large exports. They do not measure agent commands or
establish a latency threshold.

- **Release** measures wall time end to end without instrumentation.
- **Memory** samples the release host with `ps` and a 10 ms wait between
  polls. Its largest observation is a lower bound. A launcher records the
  release companion's own peak RSS via `wait4`. Do not add the peaks or
  include the launcher in release timings.
- **Stages** uses an isolated Rust copy and a [Go overlay](profile_host.go.txt).
  Each instrumented binary gets one untimed warmup.
  Scanning covers provider population, including parsing and site validation.
  Resolution includes similarity and excludes time in the row writer. Response
  output covers serializing rows, writing and flushing the provider buffer.
  Host reads include waiting for Rust and overlap with its work. JSON decoding
  subtracts those reads. SCIP encoding covers projection, sorting and protobuf
  serialization. Stages exclude setup and some host work, and cannot be summed.
  Every paired stage and memory export had identical SCIP bytes and omission
  counts within its build.

## Reproduce

Use a trusted baseline checkout at `87b41c9285b115e616c5fecf37a0c140085c3e1c`.
The measurements used candidate sources at `a1d630940`, before the v2
omission note and the review fixes. The profiling scripts were added in
`161a9f87f`, which has the same production code. Use that checkout to
repeat the historical comparison. Set `BASELINE_TREE` to the baseline checkout path.
Build a release pair in each using the same toolchain and the
[benchmark instructions](README.md). Set `BEFORE` and `AFTER` to those binary
directories. The [script](profile_export.py) needs Python 3.9+ on macOS
or Linux and the cached dependencies of both builds. Run from the candidate root.

```sh
out=$(mktemp -d)
python3 -B bench/scip/profile_export.py --baseline-source "$BASELINE_TREE" \
  --before "$BEFORE" --after "$AFTER" --out "$out/profile" > "$out/results.ndjson"
```

The measured baseline host and companion SHA-256 prefixes were
`176ed0b9fd0b` and `90e8f3c0f353`. The candidate prefixes were
`2a831d1ecfe7` and `4cfa9c73313c`. The first record gives full hashes. Each
subsequent row contains a build, round and pass. Use the median per build
and pass. The instrumentation requires a unique match at each insertion point.
Absolute paths in metadata may change byte totals between checkouts.
