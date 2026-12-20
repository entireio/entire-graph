# Standalone snapshot experiment

`standalone-graph [--profile fast|full] REPOSITORY` reads the complete committed Git tree and writes
the ordered schema 1.6 NDJSON snapshot to stdout. The comparison target is
[Production Go](../rust-production/snapshot.go), which invokes
`sem.StreamSnapshot` with the requested profile, `NoNetwork` and `MaxFiles: -1`.
Both drivers default to `fast` for compatibility with the earlier experiments.
Both drivers include Git reads, parsing, resolution, diagnostics, encoding and
a 256 KiB output buffer. Each starts in a fresh process with no graph cache.

The benchmark manifest builds the [production library](../../rust/graph-core/src/lib.rs)
and its CLI in the original benchmark target directory. Run the Rust unit tests
using the production manifest below.

## Full analysis

Pass `--profile full` to both drivers or to the comparison script.
Full analysis selects the C and C++ grammar walk and preserves declaration
metadata for type and data-flow analysis. The resolver adds receiver and
interface dispatch, inheritance, field accesses, async calls, data flows,
protocol endpoints, event channels, HTTP route links, signature types,
test subjects and MinHash similarity. It serializes evidence and source
locations for resolved boundary records. The native ordering and summary
are part of the comparison. The history pass reads up to 256 local commits for `FILE_CHANGES_WITH`.
A single-commit tree cannot produce repeated file pairs.

### Full-profile release benchmark

Rust used **41.9–59.5% less peak RSS** than Production Go on these runs.
The largest absolute saving was 2,876 MiB on Linux. Each pair shows
Production Go → standalone Rust. CPU is user time plus system time.

| Repository | Wall seconds | Speedup | CPU seconds | CPU reduction | Peak RSS MiB | RSS reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux 6.12 | 2,084.72 → 187.21 | 11.14× | 4,626.35 → 445.12 | 90.4% | 6,861.36 → 3,985.59 | 41.9% |
| Angular 19.0.0 | 69.41 → 5.40 | 12.86× | 159.39 → 10.39 | 93.5% | 502.70 → 226.14 | 55.0% |
| Kubernetes 1.32.0 | 127.82 → 28.12 | 4.55× | 279.54 → 44.78 | 84.0% | 1,745.70 → 706.98 | 59.5% |

The [raw results](trials-full.json) record the six runs in execution order,
binary hashes, Git tree IDs and SHA-256 digests of the reference streams.
The trees match the [previous fast benchmark](trials-corrected.json).
All three untimed comparisons passed before timing. The harness waited for
the fixture replay to finish, then ran one pair per repository sequentially.
Each timed stream matched the corresponding reference again. The Go driver
called the production provider directly. The Rust executable used Git with
no Go runtime or bridge.

These are single observations on an eight-core Apple M2 with 24 GiB RAM,
macOS 27.2, Go 1.27.0 and Rust 1.97.1. The one-minute load average at process
launch ranged from 6.60 to 20.02. During the Linux Go run, system-wide swap
usage reached about 38 GiB and load rose above 100. Paging can increase wall
time and lower resident memory. Peak RSS excludes swapped-out pages. Treat
the Linux ratios in particular as host-dependent. The implementations differ
in algorithms and memory layout as well as language.

### Full-profile snapshot parity

The standalone release matched all **7,997,006,602 bytes** of the uncapped
Production Go snapshots before timing. The comparison includes record order,
evidence, source ranges, confidence scores, external endpoints, diagnostics
and health summaries. Both engines advertised all 30 relation types.

| Tree | Files | Symbols | Relations | Data flows | Partial failures | Bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux 6.12 | 74,021 | 4,935,860 | 9,893,914 | 208,446 | 28,288 | 7,045,752,466 |
| Angular 19.0.0 | 8,056 | 73,475 | 242,733 | 7,796 | 289 | 176,915,042 |
| Kubernetes 1.32.0 | 17,394 | 253,141 | 1,106,509 | 35,604 | 41 | 774,339,094 |

Both implementations marked Linux `unsafe`. They reported 28,254 parse
errors and 34 oversized files. Angular and Kubernetes were rated `ok`.
No reference snapshot reported a parser timeout. Equal output preserves
Go's limitations. For example, the generic receiver scanner reads a Perl
comment ending in `one.` followed by a call to `set_variable` on the next
line as a receiver call in `tools/testing/ktest/ktest.pl`. Both snapshots
include that false positive.

## Checking semantic parity

The [semantic test harness](parity/README.md) runs the original Go package
tests and audits which assertions consume Rust results. It also reconstructs
committed source trees from those tests and compares complete snapshots in the selected profile
byte for byte. Run both checks before collecting new timing data. The
[small differential test](test_snapshot.py) explicitly requires the Express
`home` handler to resolve to `/hello`, along with tool registration, Python
calls, Compose configuration and Terraform dependencies.

The [fast-profile correctness report](parity/RESULTS.md) separates tests that consumed
Rust results, Go-only outcomes and byte comparisons. The
[run data](parity/results.json) lists the original tests that exercised each
Rust API, including cancellation, and preserves failures and retry outcomes.

For the full port, the standalone release and Production Go produced
identical full snapshots on **2,364 unique trees** from 1,179 Go tests.
The [replay](parity/README.md#capture-and-compare) reused the source
captures from the fast experiment. Seven of the 2,686 captures contained
no source. The rest were deduplicated and projected into committed Git
trees. The same release also matched the saved fast-profile Go snapshots
on all 2,364 trees. These comparisons cover the serialized outputs.
The original Go package tests ran separately in Go.

An intermediate full replay found 136 differing trees and stopped two Go
processes at the six-minute harness limit. Both completed with a two-hour
outer limit, including a JavaScript case that wrote 6,614,824,927 bytes per
engine. A later comparison caught a Swift existential delegate resolving
to the right method with the wrong confidence. The final replay checked
the corrected release against all Go streams without filtering, normalizing
or skipping differing records. The full Go package also passed with a
90-minute package timeout after earlier deadline failures. Individual
parser deadlines were unchanged.

## Corrected fast-profile release benchmark

At `0ec42181`, the corrected Rust fast snapshot used **31.7–46.7% less
peak RSS** than Production Go. Linux had the largest absolute saving at
1,110 MiB. Angular had the largest relative reduction in memory and CPU time.

Paired values show Production Go → Rust, using arithmetic means of two
runs per executable. Speedups and reductions use the unrounded means.

| Repository | Wall seconds | Speedup | CPU seconds | CPU reduction | Peak RSS MiB | RSS reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux 6.12 | 71.65 → 23.17 | 3.1× | 186.84 → 35.50 | 81.0% | 3,498.2 → 2,388.1 | 31.7% |
| Angular 19.0.0 | 55.97 → 3.73 | 15.0× | 115.72 → 7.80 | 93.3% | 305.7 → 162.8 | 46.7% |
| Kubernetes 1.32.0 | 72.42 → 12.74 | 5.7× | 108.43 → 26.04 | 76.0% | 821.8 → 511.7 | 37.7% |

The [raw results](trials-corrected.json) include both pairs in execution order.
Each engine went first once on each repository. The uncapped Git trees and
binary hashes matched the [correctness run](parity/results.json). Before timing,
the harness compared 2,700,739,880 bytes of fresh Rust output against saved
Production Go streams. All 12 timed outputs also matched those references
byte for byte. This verifies the fast snapshots on these trees, including
their partial failures. See the [coverage limits](parity/RESULTS.md#limits)
for APIs outside that comparison.

The host was an eight-core Apple M2 with 24 GiB of RAM on macOS 27.2,
using Go 1.27.0 and Rust 1.97.1. The one-minute load average ranged from
8.60 to 14.58 at launch. Two pairs give a short comparison. Host load and
filesystem caching can affect wall time. Differences from earlier runs
cannot be attributed solely to the route fix or to the language.

## Historical measurements before the route fix

The figures below apply to the earlier implementation at `14195afa`.
That version missed Express registrations outside the three benchmark
trees. The figures do not measure the corrected resolver.

The standalone executable used **27–47% less peak RSS** on these three trees.
The largest absolute reduction was 983 MiB on Linux. All 2,700,739,880 bytes
matched Production Go before timing. Each of the six timed outputs matched
its corresponding full reference again, including order, signatures, hashes,
edge metadata, partial failures and health statistics. The input trees, Go
binary and SHA-256 digests also match the earlier experiment.

Each pair below shows Production Go → standalone Rust. The
[raw measurements](trials.json) include binary and stream digests, Git tree
IDs, counts, execution order and starting load averages.

| Tree | Elapsed seconds | CPU seconds | Peak RSS MiB | RSS reduction |
| --- | ---: | ---: | ---: | ---: |
| Linux 6.12 | 102.70 → 23.53 | 244.64 → 40.03 | 3,633.17 → 2,650.22 | 27.1% |
| Angular 19.0.0 | 86.44 → 3.79 | 165.38 → 8.88 | 302.53 → 160.73 | 46.9% |
| Kubernetes 1.32.0 | 129.59 → 16.49 | 141.82 → 33.88 | 826.11 → 485.56 | 41.2% |

One timed pair per tree ran on an eight-core arm64 Mac with 24 GiB of RAM,
Go 1.27.0 and Rust 1.97.1. The host was busy and the one-minute load average
ranged from 38 to 130 at process start. Treat the speedups as preliminary.
The comparison covers two implementations with different algorithms and
memory lifetimes. It cannot isolate the contribution of the language, removal
of the bridge or any single optimization.

The [Angular profiling follow-up](profile/README.md) measures the cost of
repeated scans in Production Go and tests changes to those algorithms in
isolation. It documents how the Express failure escaped the Angular comparison.

The benchmark used the untimed Go streams generated during this run via
`--references`. An additional pass ran the Rust binary with only Git on PATH.
The binary linked libc++ and libSystem, with no Go runtime or bridge symbols.
The [small differential test](test_snapshot.py) also checks an independent
Git fixture with a syntax error and an uncommitted source edit.

## Implementation

- Rust lists the committed tree, reads blobs through Git batch pipes, applies
  file and Go build selection, and hashes file contents. Git is the only
  runtime subprocess.
- Up to eight parser workers fill per-file results in place. The build compiles
  native Tree-sitter and the pinned C/C++ grammars directly. The scanner,
  declaration walk and resolver share Rust source with the
  [earlier overlay](../rust-production/README.md). Conditional compilation
  excludes the overlay entry points. No Go build, runtime, callback or
  serialized intermediate graph participates in the Rust run.
- Rust assigns compound IDs and containers, streams symbols, resolves
  structural, import, call, construction, route and configuration edges,
  deduplicates them and serializes external endpoints and health statistics.
  The source blobs and per-symbol strings remain resident during resolution.
  This allocation strategy is relevant when interpreting peak memory.
- The wire metadata names the same pinned grammar distribution as the Go
  provider. The parser source defaults to its downloaded module directory.
  Set `TREE_SITTER_DIR` to an unpacked copy of
  `github.com/smacker/go-tree-sitter@v0.0.0-20240827094217-dd81d9e9be82`
  to build without a Go installation. The existing Perl, Objective-C and Rust
  grammar sources live under `internal/sem/grammars`.

## Scope

The benchmark executable covers committed-tree snapshots. The production
CLI also provides worktree mode, search,
SQLite storage or incremental caches. The parser now builds the additional pinned
grammars in [build.rs](../../rust/graph-core/build.rs). The executable also resolves framework
registrations, mounted routers, file-based routes and configuration references.
The optional `parity` feature exposes a test-only raw parser interface.
Use the default feature set for the standalone executable.

The historical fast measurements cover nine relation types. Equality on
these inputs does not establish parity for arbitrary source, Go internals,
time limits, cancellation, custom policies or private metadata.
The [coverage report](parity/README.md#reading-the-results)
distinguishes direct assertions, projected inputs and uncovered tests.

## Reproduce

From the repository root, use a recent stable Rust compiler, a C/C++ toolchain,
the pinned parser sources, Git and Python 3.9 or later. Building the reference
also requires the production Go toolchain and CGO. Set `angular`,
`kubernetes` and `linux` to distinct local repository roots. Keep HEAD fixed.
The test machine had the Cargo dependencies cached. Omit `--offline` on
the first build if necessary.

```sh
set -eu
work=$(mktemp -d)
spike=bench/rust-standalone
driver=bench/rust-production
profile=full
cargo build --manifest-path "$spike/Cargo.toml" --locked --release --offline
cargo test --manifest-path rust/graph-core/Cargo.toml --locked --release --offline
python3 -B "$driver/test_compare.py"
go build -buildvcs=false -o "$work/production" "$driver/snapshot.go"
python3 -B "$spike/test_snapshot.py" --profile "$profile" --go "$work/production" --rust "$spike/target/release/standalone-graph"
python3 -B "$driver/compare.py" --profile "$profile" --work "$work" --pairs 1 \
    --go "$work/production" --rust "$spike/target/release/standalone-graph" \
    "$angular" "$kubernetes" "$linux" > "$work/report.json"
```

The harness performs an untimed byte comparison for **every** tree before
starting any timed pair. It compares every timed stream again to the Go
reference and aborts on a mismatch. For a resumed run, `--references DIR`
accepts the same untimed Go output under `DIR/REPO_BASENAME.ndjson`.
These files are read only by the comparison harness. Each executable receives
only the profile and repository path. The reference includes the absolute repository root,
so a checkout in another directory has a different stream digest.

The harness measures elapsed time and wait4 user plus system CPU seconds.
RSS is the operating system's peak resident memory in MiB, which does not
sum concurrent Git processes. Comparison, digesting and compilation are
outside the timed interval. Pair order alternates by repository and reverses on the second pair.
