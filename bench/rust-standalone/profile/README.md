# Why Angular's fast snapshot got faster

This profile describes the earlier Rust implementation at `14195afa`.
The current resolver handles the [Express fixture](route-fixture.js).
The [differential test](../test_snapshot.py) and reproduction script require
that fixture to match Go. The measurements below predate that correction.

The [original pair](../trials.json) took 86.441 s in Production Go and
3.788 s in standalone Rust (22.8× elapsed, 18.6× CPU). The two programs
ran different algorithms and covered different cases. Both used the same
native Tree-sitter grammars. The largest measured opportunity was in the
work **after parsing**, especially JavaScript and TypeScript relations.

The original CPU ratio explains most of the elapsed ratio. Go averaged
1.91 CPU seconds per second of elapsed time and Rust averaged 2.35. That
1.23× difference in effective CPU use multiplied the 18.6× CPU ratio to
22.8×. Serial work, waiting and host scheduling can all affect this
multiplier. It does not measure a compiler advantage.

## Controlled comparison

**About two-thirds of the CPU gap was recoverable in Go.** In the first
series, changing source retention and scan algorithms in Go saved 118.26
CPU seconds out of a 172.24 second gap, or 68.7%. The indexed version
still used 6.2× the CPU of the standalone Rust program and 94 MiB more
peak RSS than Production Go.

| First series | CPU s | Elapsed s | Peak MiB | CPU s saved vs prior row | Share of total CPU gap |
| --- | ---: | ---: | ---: | ---: | ---: |
| Production Go | 182.63 | 212.94 | 283.69 | — | — |
| Cached Go | 159.02 | 158.41 | 357.00 | 23.61 | 13.7% |
| Routes Go | 101.99 | 64.68 | 347.62 | 57.03 | 33.1% |
| Indexed Go | 64.37 | 47.92 | 377.73 | 37.62 | 21.8% |
| Indexed Go with Rust walker | 59.27 | 40.08 | 377.27 | 5.10 | 3.0% |
| Standalone Rust | 10.38 | 10.15 | 158.28 | 48.88 | 28.4% |

That last 28.4% mixes other algorithm and feature differences, native
bindings, allocation, regex engines, runtime and compiler effects. The
3.0% walker result also includes the change in native access. Neither
number identifies the effect of the programming language alone.

Reversing the walker pair yielded 62.81 CPU seconds with the Rust walker
and 67.03 with the Go walker, a 4.22 second saving versus 5.10 in the first
pair. Both comparisons suggest a 6–8% reduction within the indexed Go
build. The standalone Rust repeat took 10.95 CPU seconds. We have no
repeat for the other three rows.

The denominator is the difference in seconds between Production Go and
standalone Rust in this series. The same calculation for elapsed time
gives 81.4% recovered in Go. Elapsed time is particularly noisy here.
The eight-core arm64 Mac had one-minute load averages of 406–603 at launch,
with competing builds and tests. The endpoints ran 21.0× apart in elapsed
time and 17.6× in CPU. Treat the incremental effects as estimates from
single runs. CPU is user plus system time from wait4, including reaped
children. Peak RSS does not sum concurrent processes.

All six builds ran separately on Angular 19.0.0, tree
`56b4155f9c05f07ae8d98b5fb0fc4ee44e284548`. Each read committed source,
with the fast profile, no file count limit, no graph cache and no saved
analysis from another process. The harness compared the entire ordered
NDJSON to Production Go using `cmp` outside each timing. All 108,602,365
bytes matched, including 8,056 files, 73,475 symbols, 145,903 relations and
289 partial failures. The original and follow-up used the same two endpoint
binaries. [Raw runs](timed.jsonl) include their hashes and execution order.

The four controls start from the [production driver](../../rust-production/snapshot.go)
and use temporary Go build overlays. Each row adds to the preceding control.

1. **Cached** keeps each successful source read by path for that one process.
2. **Routes** probes for possible verbs and mounts, compiles a fixed regex
   once, and defers detailed Express and Fastify extraction until needed.
3. **Indexed** also reuses constant assignments and direct re-export lists,
   anchors declaration scans at possible imports and gates dynamic-expression
   scans. It keeps the Go scope pass, resolution and output pipeline.
4. **Walker** replaces only the declaration walk on JS/TS in the indexed
   build with the [native Rust walk](../../rust-production/overlay/syntax_bridge.go).
   The production parser, metadata extraction and remaining pipeline stay
   in Go or C. This is the closest test here of changing implementation
   language in one component. It also changes Tree-sitter access, Go node
   caching, allocation and the number of calls across the native boundary.

The controls are experiments. Their caches assume one snapshot per process.
Byte equality on these inputs cannot prove the scan guards are equivalent
on every possible input. The cost of a step depends on the earlier steps.

## Where the CPU went

[Go stage counters](go.json) and [Rust stage counters](rust.json) are
separate instrumented runs. Values below are process CPU seconds, including
all worker threads. Stage boundaries differ slightly. Go emits files and
symbols during parsing. Rust emits them separately. Git CPU is listed for
the entire process because a child is charged when reaped.

| Work | Production Go | Indexed Go | Standalone Rust |
| --- | ---: | ---: | ---: |
| Parse, IDs and file/symbol output | 24.25 | 24.86 | 7.12 |
| Direct JS routing | 10.60 | 3.66 | No equivalent pass |
| Per-file relations and emission | 84.52 | 31.78 | 1.16 |
| Cross-file Express/Fastify routing | 41.34 | 0.89 | No equivalent pass |
| All process CPU, excluding children | 163.49 | 63.97 | 8.85 |
| Child CPU | 12.98 | 1.78 | 0.39 |

The two Go routing rows alone consumed 51.94 CPU seconds. Candidate checks
and reuse in Go cut this to 4.55 seconds. This is why pricing the missing
Rust functionality at the full cost of Go's current implementation would
overstate the cost of restoring it.

The three Go relation rows consumed **83.5%** of process CPU. Together they
fell from 136.46 to 36.33 seconds. The parse stage barely moved. Including
children, the independent stage measurements close about 66% of the CPU gap.

- Successful source-reader calls fell from 108,662 (412,934,951 bytes)
  to 8,059 (37,401,269 bytes), with 100,603 cache hits. These count provider
  reads, not disk operations. Rust keeps blobs and builds a
  [module and export index](../src/edges/modules.rs).
- The [Go CPU and allocation profiles](go-pprof.txt) put 56.2% of CPU samples
  under regex search, 26.7% under the cross-file router, 13.3% under JS
  string constants and 9.8% under imported JS bindings. These cumulative
  stacks **overlap**. The production [router](../../../internal/sem/provider.go#L27687)
  builds route, plugin, mount, constant and import information even for
  files that will never participate in a join. The [JS constant resolver](../../../internal/sem/provider.go#L23912)
  can match the same assignment list five times per invocation.
- Go made 61.1 million cgo calls and allocated 8.60 GB cumulatively,
  with roughly 1.45 GiB attributed to Tree-sitter node caching. Allocation
  volume differs from peak RSS. Time in cgo includes native computation.
  Go also builds [JS namespace and call-site state](../../../internal/sem/provider.go#L5754)
  in a second syntax pass. The standalone resolver lacks an equivalent pass.
- The [two walker profiles](walker-pprof.txt) clarify what the substitution
  changed. The indexed Go build made exactly the same 61,108,133 cgo calls
  as Production Go while cutting cumulative Go allocation to 5.53 GB.
  The Rust walker brought that down to 31,869,100 calls and 4.59 GB of Go
  allocations. Native allocation is outside the Go heap profile. After the
  swap, regex search still accounted for 46.3% of sampled CPU and the
  separate JS scope pass for 19.7%. Those percentages can overlap.
- In Rust, parsing and IDs took 7.00 of 9.24 CPU seconds including children.
  Native Tree-sitter took 4.34 seconds over 6,263 parses and declaration
  traversal took 1.07 seconds. The [macOS sample](native.json) of the
  uninstrumented binary also found the parser on 12,143 of 19,831 worker
  stacks. These are wall samples that include waits. Thread detail in the
  Rust profile is nested inside the phases.

## A semantic difference Angular did not catch

All 13 Angular `HANDLES_ROUTE` edges had the reason “route-like string
literal found inside handler symbol”. None required Express handler
registration. The [standalone registration code](../src/routes.rs)
covers Go and Python. Its [literal scan](../src/edges/routes.rs) does not
replace the JS registration pass.

On the [four-line holdout](route-fixture.js), Production Go and all four
controls emit three relations, including an exact `HANDLES_ROUTE` from
`home` to `external:route:/hello`. Standalone Rust emits two relations and
omits that edge and its external endpoint. That missing work is a correctness
gap. The Go controls demonstrate that most of the cost of the cross-file
pass on Angular can be avoided. The separate fixture checks direct JS
registration only.

The indexed Go overlay passed 25 selected tests, including cross-file
Express mounts, Fastify plugins, imported handlers and scan cancellation.
The filter also matched unrelated tests containing “Expression”. The
unmodified CLI and semantic package suites each hit the ten-minute
timeout. Both tests active at timeout passed when rerun individually.

## Engineering recommendation

Start with route candidate checks, lazy extraction and reusable import and
constant indexes in Go. Measure bounded source retention separately because
of its RSS cost. Validate those changes against framework fixtures and more
repositories before adopting them. Restore missing JS semantics and compare
the same algorithms on both sides before deciding on a Rust rewrite.

## Reproduce

From the repository root at spike revision `14195afa` with these profiling
files, use the [standalone build prerequisites](../README.md#reproduce),
cached Cargo dependencies, and a local checkout at the Angular tree above.

```sh
sh bench/rust-standalone/profile/reproduce.sh /absolute/path/to/angular
```

[The script](reproduce.sh) builds the controls in a temporary directory,
runs pprof, records CPU phases, compares the holdout and times each build.
It prints the scratch path and retains the profiles. The snapshot includes
the absolute path, so comparisons must use a reference generated at that path.
For the optional macOS sample, run the release binary with stdout redirected,
then run `/usr/bin/sample PID 15 1 -mayDie` against its live process and
compare its completed output to the same reference.

To repeat the selected checks, set `work` to the printed scratch path.

```sh
go test -overlay="$work/indexed/overlay.json" ./internal/sem -v \
    -run 'Express|Fastify|JavaScriptReexport|JavaScriptImport|StaticJSString|ImportedJavaScript|JSRouter|JavaScriptRoute'
```
