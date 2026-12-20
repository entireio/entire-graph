# Rust inside the production provider

This experiment compares the production Go provider with a mixed Go and
Rust build of the same provider. Both execute the same [driver](snapshot.go)
and call `sem.StreamSnapshot` on committed Git source. The workload is the
production **fast** profile, including all its language and file policies,
without a file count limit. Both emit the complete ordered NDJSON stream.
They share no precomputed graph, parsed source facts or graph cache.

## Results on Linux, Angular and Kubernetes

The mixed build used **more peak RSS on all three trees**. It used less CPU
time in this sample. Linux showed the largest differences, with 268 MiB
more peak RSS and 93.6 fewer CPU seconds. These results do not establish a
memory advantage for this port.

Each cell shows Production Go → Go with Rust replacements. The percentages
use Production Go as the denominator. One timed process per build per tree
followed an untimed parity pass. See the [raw runs, tree IDs, binary hashes
and stream digests](trials.json).

| Repository | Elapsed seconds | CPU seconds | Peak RSS MiB |
| --- | ---: | ---: | ---: |
| Linux 6.12 | 124.94 → 98.98 (-20.8%) | 241.64 → 148.06 (-38.7%) | 3,608.22 → 3,876.25 (+7.4%) |
| Angular 19.0.0 | 74.89 → 71.36 (-4.7%) | 139.91 → 134.59 (-3.8%) | 319.73 → 333.48 (+4.3%) |
| Kubernetes 1.32.0 | 91.04 → 82.92 (-8.9%) | 128.45 → 108.66 (-15.4%) | 800.62 → 823.78 (+2.9%) |

Every initial comparison and every timed run matched the reference stream
byte for byte. Across the three trees the reference streams totaled
2,700,739,880 bytes. The existing provider's partial failures are included
in the comparison. Equal streams preserve its limitations as well.

| Repository | Files | Symbols | Relations | Partial failures | Bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Linux 6.12 | 74,021 | 1,949,359 | 3,313,683 | 78 | 2,182,371,026 |
| Angular 19.0.0 | 8,056 | 73,475 | 145,903 | 289 | 108,602,365 |
| Kubernetes 1.32.0 | 17,394 | 253,135 | 589,412 | 41 | 409,766,489 |

The Go source was the combined branch at `68231786`. Go 1.27.0 and
Rust 1.97.1 ran on a 24 GiB arm64 Mac with the provider's default worker
limit of eight. Each pair ran sequentially, Go first for Angular and
Linux, Rust first for Kubernetes. Filesystem caches were left warm.
Other host activity varied substantially. One-minute load averages at
process launch ranged from 26.8 to 95.2. The single pairs give no
variance estimate. In particular, avoid treating the small Angular
difference as evidence of a speedup.

The Linux result includes an algorithm change in include lookup. Neither
the timings nor the RSS readings isolate the effects of individual
replacements. The earlier standalone prototype produced different graphs,
so its measurements cannot be combined with these.

## Implementation boundary

The [build script](build.py) compiles a Rust static library and generates
a Go build overlay outside the checkout. The overlay redirects specific
production functions, leaving ordinary builds unchanged. The retained Go
implementations of replaced routines are available to differential tests.
The experiment has no dependency on the older standalone prototype.

| Stage | Runs in Rust | Remains in Go or C |
| --- | --- | --- |
| [Fast C/C++ scanner](../../rust/graph-core/src/shared/c.rs) | Lexical masking, type and function extraction, signatures, line ranges and ordering | Go owns cancellation and converts the returned entities to provider records |
| [Go, JS/JSX, TS/TSX declarations](../../rust/graph-core/src/shared/syntax.rs) | Native AST traversal, scope, declaration classification, field and receiver extraction, depth checks | Production preprocessing and parser invocation, pinned Tree-sitter C grammars, metadata, signature helpers and supplemental recovery |
| [Containment and imports](../../rust/graph-core/src/shared/structure.rs) | Lexical parents, cross-file type index and container selection, direct relative JS/TS and Python imports, C includes, Go module import lookup | Manifest parsing, JS package and path aliases, partial types, import scanning and bindings, specialized language helpers |
| [Calls and constructors](../../rust/graph-core/src/shared/relations.rs) | Generic call scanner, JS/TS callback scanning, same-file, imported, raw binding, package and global target selection, ambiguity and overload rules | Candidate discovery and language filters, module predicates, specialized namespace and language dispatch, evidence and public record construction |

Unchanged Go stages include Git access, file eligibility checks, other
languages, compound IDs, configuration, routes and resource relations,
deduplication, summaries and serialization. Fast mode skips the expensive
C/C++ call scan in both builds. Full-profile receiver resolution is outside
this experiment. Results measure the cost of replacing these particular
functions in production, including FFI. They cannot establish the performance
of a standalone Rust rewrite or a different profile.

There are implementation differences even when all output matches. The
Rust C include resolver indexes path suffixes up front. Go scans known
paths when it needs a suffix match. The call bridge packs candidate data
and evaluates import predicates before Rust can select a same-file hit.
Go can sometimes finish that lookup earlier. The C scanner calls back
into Go to poll cancellation even without an explicit deadline.
Rust allocations also fall
outside Go heap accounting, so compare process RSS.

## Build and test

From the repository root on a 64-bit Mac or Linux machine with CGO, use the
repository Go toolchain and its locally cached dependencies, a C compiler,
a recent stable Rust compiler and Python 3.9 or later. No Cargo registry
packages are needed. Set the three repository variables to local Git roots.

```sh
set -eu
work=$(mktemp -d)
spike=bench/rust-production
go build -buildvcs=false -o "$work/production" "$spike/snapshot.go"
python3 "$spike/build.py" "$work/native"
overlay="$work/native/overlay.json"
python3 "$spike/test_compare.py"
go test -timeout 30m -overlay="$overlay" ./internal/sem -run '^TestRust'
RUST_C_PARITY_REPO="$linux" RUST_SYNTAX_CORPUS="$angular:$kubernetes" \
    go test -timeout 30m -count=1 -overlay="$overlay" ./internal/sem -v \
    -run '^TestRust(FastCFamilyRepository|SyntaxCorpus)$'
```

The optional corpus tests walk raw Git blobs, including files that the
provider may exclude. They compare internal entity fields before downstream
processing. Their counts differ from the final public snapshot by design.
On Linux, all 1,874,203 fast C/C++ entities matched over 59,960 blobs.
The Go and JS/TS walks matched all 326,876 declarations across 21,437
blobs in Angular and Kubernetes. The focused tests also include 2,000
generated C/C++ cases, 3,000 resolver cases and 5,000 scanner cases.

The combined overlay passed the focused tests, including the multilingual
parallel snapshot matrix. A separate run of the whole semantic package
reached the default ten-minute test timeout during
`TestSearchLargeWorktreeAliasBoundariesBeforePoolLimit`. That test passed
in a targeted rerun with the repository's 30-minute timeout. A completed
full-suite result is unavailable.

For diagnostic builds, pass one or more module names after the destination
to `build.py` (`c`, `syntax`, `relations`, `structure`). Leave this list
empty to include every module. Rebuild whenever the checkout changes.

## Compare

Use distinct repository directory names, keep their HEADs fixed, and allow
several GiB of scratch space. One fresh reference per repository is retained
until timing completes. The harness stops at the first differing record
and emits no final benchmark report on failure.

```sh
python3 "$spike/compare.py" --go "$work/production" --hybrid "$work/native/port" \
    --work "$work" --pairs 1 "$angular" "$kubernetes" "$linux" > "$work/report.json"
```

The harness checks all three snapshot pairs byte for byte before timing.
This includes the header, files, symbols, external endpoints, typed edges,
metadata, warnings, partial failures and completeness. It compares every
timed stream to its reference again after the process exits. No records,
fields, ordering or diagnostics are normalized. The recorded SHA-256
includes the absolute repository root, so a different checkout path changes
the digest. A matching stream demonstrates parity for those inputs and
options only.

Timing includes startup, reading the Git tree, parsing, resolution, NDJSON
encoding, buffered output to a local file and exit. It excludes compilation,
comparison and hashing. CPU is user plus system time reported by wait4. Peak
RSS is the operating system's high-water mark. It excludes the sum of
simultaneous Git subprocess memory. Pair order alternates. Use more pairs on a quiet
host for decisions sensitive to small differences.
