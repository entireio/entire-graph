# From Git source to graph queries

**Keep the Go provider.** Rust reduced median peak RSS by 7–10% against a
Go implementation of the same algorithm. The largest saving was 123 MiB
on Linux. CPU time differed by less than 5% on each tree. Neither engine
won consistently on elapsed time. The larger differences from the existing
provider involve changes to what gets parsed, represented and resolved.

## Matched Go and Rust implementations

Each cell shows **Go → Rust**, with separate medians of three fresh
processes per engine. Eight workers read every eligible blob from HEAD
without a file limit. Each run includes Git access, Tree-sitter parsing,
declaration extraction, relation resolution, building both adjacency
indexes, six two-hop queries and shutdown. It starts without an existing
graph. Filesystem caches were left warm.

| Repository | Wall seconds | CPU seconds | Peak RSS MiB | RSS change |
| --- | ---: | ---: | ---: | ---: |
| Linux 6.12 | 32.83 → 34.55 | 170.71 → 170.18 | 1,190.3 → 1,067.0 | −10.4% |
| Angular 19.0.0 | 1.07 → 0.78 | 5.01 → 4.80 | 74.6 → 69.4 | −6.9% |
| Kubernetes 1.32.0 | 4.96 → 6.25 | 28.33 → 29.25 | 365.6 → 329.6 | −9.9% |

Rust used less peak RSS in all nine pairs. The two programs share the
native parser, grammars and syntax capture code. They independently manage
Git workers, extract declarations from spans, resolve calls and construct
the graph. The median retired instruction counts differed by less than 1%
on every tree. This comparison measures the whole pipeline including
shared work. It cannot attribute elapsed time to a particular stage.

Host load rose substantially during testing. The first Linux Go run also
overlapped a separate repository query for several seconds. Both Linux
runs in the third pair took over 44 seconds. The small sample and changing
load make the apparent speed differences on Angular and Kubernetes
particularly uncertain. The [trial data](source-trials.csv) include
all 18 runs, with retired instructions in billions.

| Tree | Go wall seconds, in order | Rust wall seconds, in order |
| --- | --- | --- |
| Linux | 32.83, 31.83, 44.51 | 30.78, 34.55, 44.26 |
| Angular | 1.19, 0.97, 1.07 | 0.78, 0.78, 1.12 |
| Kubernetes | 4.31, 4.96, 6.42 | 4.63, 6.95, 6.25 |

## What matched

All three full symbol and typed edge dumps matched between engines.
Diagnostics and the six traversal results also matched across all timed
runs. Dumping the graph was a separate untimed validation step.

| Tree | Parsed files | Files with syntax errors | Defines | Contains | Imports | Resolved calls | Unresolved calls |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux | 59,953 | 29,998 | 866,420 | 18,723 | 379,724 | 1,992,946 | 2,201,423 |
| Angular | 5,377 | 3 | 34,174 | 13,004 | 18,605 | 25,880 | 30,917 |
| Kubernetes | 15,213 | 3 | 182,609 | 534 | 90,926 | 244,238 | 620,895 |

The kernel result warrants particular caution. About half its raw C and
header files contained Tree-sitter error or missing nodes. Both engines
kept recoverable spans and reported each affected file. They never run
a preprocessor. Calls use a name and scope heuristic without type checking.
Imports point to literal module names. Identical results establish
agreement between the prototypes, leaving potential shared errors and
missing relations unmeasured.

A spot check of the C grammar found error nodes at `ATOMIC_OPS` in
`arch/alpha/include/asm/atomic.h:157`, `__initdata` in `init/main.c:138`
and a `DEFINE_PER_CPU` argument in `net/ipv4/tcp.c:296`. The grammar also
reported errors around inline assembly in `arch/alpha/boot/bootp.c:122`.
These examples illustrate where recovery happens. The count of affected
files gives no estimate of the number of incorrect symbols.

## Existing Go provider

For context, one separate run per tree piped the existing Go provider at
`68231786` through [export.go](export.go) directly into the compact Go
query engine. It ran the fast profile without a file count limit, then
answered the same six queries. The provider handles additional languages,
file policies, metadata, stable identities and more relation types. Its
C fast path also uses a different parser. Timings include streaming the
projection and exclude the CLI search, ranking and SQLite store.

| Tree | Symbols | Relations | Partial failures | Wall seconds | CPU seconds | Sampled peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Linux | 1,949,359 | 3,313,683 | 78 | 98.05 | 215.91 | 3722.4 |
| Angular | 73,475 | 145,903 | 289 | 68.27 | 142.73 | 312.6 |
| Kubernetes | 253,135 | 589,412 | 41 | 76.45 | 118.54 | 1100.4 |

Host load varied across these runs. Wall and CPU time cover the
pipeline. Peak RSS here is the maximum sum of the two processes' resident
sizes sampled every 10 ms via macOS libproc. It excludes Git children,
can double-count shared pages and may miss short peaks. Each query matched
the corresponding result from the [previous provider export](RESULTS.md).
On Linux, the provider projection yielded 11,524 starting nodes for
`sk_buff`. Both prototypes yielded four. Even a single traversal can
therefore represent a substantially different amount of work.
A language speedup cannot be inferred by dividing these rows by the
prototype measurements.

## Reproduction

Use the [source build and harness](SOURCE.md) with `--source-jobs 8 --pairs 3`
and one row of names at a time. Tree IDs identify the local Git fixtures.
The eligible extensions are `.c`, `.h`, `.go`, `.ts` and `.tsx`, including
vendored files and tests.

| Repository | HEAD tree | Names |
| --- | --- | --- |
| Linux 6.12 | `ac4266ccaf1cf79e8fb22ad3e0d86deac358ffb9` | `tcp_sendmsg_locked schedule kmalloc printk sk_buff __missing__` |
| Angular 19.0.0 | `56b4155f9c05f07ae8d98b5fb0fc4ee44e284548` | `detectChangesInternal Component Injector createComponent renderComponent __missing__` |
| Kubernetes 1.32.0 | `7c62a5102920195221daaed651eed0427ca00a56` | `syncPod Kubelet NewPod Pod Run __missing__` |

The recorded runs used a 24 GiB arm64 Mac, Go 1.27.0, Rust 1.97.1 in
release mode and the repository's pinned Tree-sitter module. Each pair
ran sequentially, reversing order between rounds. Linux and Angular
started with Go, Kubernetes with Rust. For these measurements the dump
comparison ran between rounds two and three. The harness performs that
check first instead. The recorded numbers come from macOS
`/usr/bin/time -lp`, with CPU measured as user plus system time and
maximum resident set size in bytes divided by 1,048,576. This peak
measures the engine process, excluding the sum of its Git workers' RSS.
