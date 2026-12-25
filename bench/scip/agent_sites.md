# Should agent commands consume measured call positions?

**Keep collection confined to full SCIP export.** The [RFD 0006](../../docs/adr/0006-reference-positions.md)
experiment found a real navigation benefit. Searching source picked a shadowed
function once and missed half the repeats. Reopening and resolving the caller
file cost far more than the current search. Stored positions reduced the cost
of annotating `impact` but added work for `neighbors` and every cold build.
These measurements cover annotation only. They cannot establish an agent
latency win or justify changing the store.

## Reproduce

From the repository root, with Python 3.9+, Go and the release Rust companion
built from the candidate, run

```sh
mise run build:rust
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" python3 bench/scip/agent_sites.py
```

The [runner](agent_sites.py) uses a Go test overlay to compile the
[experiment](testdata/agent_sites_test.go) into a temporary CLI test binary.
Each fresh process builds a full Rust worktree snapshot, selects the same 66
direct callers via both CLI response builders (depth 1, limit 100), and tests
three approaches on that fixed answer. Timers start **after** graph lookup and
stop before rendering. The experiment writes only disposable fixture data and
a separate SQLite database. It adds no product flag or persistent cache format.

* **Current** runs the production call-site annotators, including source reads,
  masking, token search, guards and windows. Impact drops the context.
* **On demand** reopens the one requested caller file through a fresh full
  Rust SCIP export, decodes its positions, then annotates. This includes worker
  startup, scope recovery, resolution, SCIP encoding and decoding. A dedicated
  scoped collector might cost less. A real caller may require dependencies
  outside the requested file.
* **Persisted** reopens SQLite and decodes one JSON array of four-integer
  ranges keyed by target ID. Only this fixture has one file, one target and
  disjoint caller spans. Partitioning by span here avoids a general edge join.
  Production would need native edge keys, provenance checks and invalidation.

## Navigation results

The 7,381-byte Go file has 64 callers with eight calls on four lines each,
one guarded caller with a misleading comment and one caller with a local
`Target` closure before the real call to the package function. Inline markers
define the expected UTF-8 coordinates independently of the resolver.

| Both verbs | Correct first lines | Sum of reported site counts | JSON bytes for 66 call sites, neighbors / impact |
|---|---:|---:|---:|
| Current | 65/66 | 259 | 3,815 / 3,725 |
| Either measured prototype | 66/66 | 514 | 3,747 / 3,704 |

Current recovery counts distinct matching lines, missing 256 same-line repeats
and including one shadowed call. Both prototypes matched all 514 labeled
ranges. They keep one entry per caller with the first location and a count.
The test checks that the guarded window is preserved and that removing all
positions restores current annotations for both verbs. JSON sizes measure
only the call-site objects serialized as an array.

## Costs

Elapsed milliseconds, median / nearest-rank p95 across 24 fresh Go processes
on 24 December 2026 UTC. Each of the six variant orders ran four times.
Every process used the same fixture, a fresh sidecar, warm OS caches and
`GOMAXPROCS=4`. The host was a shared Intel Xeon W-3245 Mac running macOS
26.6.2, Go 1.27.5 and Rust 1.100.1. The initial Phase 2 release companion
had SHA-256 `c3bc037fe72a603e4f358cce432005f300aa449c93e28c67c20487d56dc2115c`.
Background jobs can affect the tails.

| Annotation | Current | On demand | Persisted |
|---|---:|---:|---:|
| Neighbors | 2.011 / 3.318 | 97.218 / 164.955 | 3.023 / 4.295 |
| Impact | 2.140 / 4.116 | 97.191 / 157.462 | 0.673 / 1.290 |

Neighbors still requested source 66 times through one memoized reader for
guards and context. Current impact did the same. With full coverage the
prototypes skipped these requests for impact. On demand still had to parse
the file.

Building the separate database from scratch took **98.713 / 164.571 ms**,
including **95.368 / 160.046 ms** for fresh collection and **3.282 / 5.043 ms**
for encoding and writing. Each new build, miss or forced rebuild pays this
full cost in the prototype. The payload was 7,737 bytes and SQLite occupied
16,384 bytes. Page overhead and a second parse are specific to this design.

Reconsider agent integration only with agreed latency, memory and storage
limits. Measure a real integrated build, upgraded and missing stores, partial
coverage, warm lookups, peak RSS and full responses on the pinned large
repositories. The [large-repository comparison](large.md) measures ordinary
commands with collection disabled and cannot answer those opt-in questions.
