# Handover task for the Rust graph engine

Bring the Rust preview up to date with current `main` and verify that it
preserves production Go behavior. Work on a new integration branch so the
tested preview remains available for comparison. Leave Go as the default.
Benchmarking was stopped by request. Keep it stopped unless the user restarts it.

## Start on another computer

Use the full Git history. From a new directory with access to the repository,
run the following commands.

```sh
git clone --branch codex/graph-rust-core-spike https://github.com/entireio/entire-graph.git
cd entire-graph
git fetch origin
git merge-base --is-ancestor c1757016c54dd8f954be6b50e3754ac7ac80b2c7 HEAD
git status -sb
git rev-list --left-right --count origin/main...HEAD
git switch -c codex/rust-main-integration
```

Read [AGENTS.md](../AGENTS.md), the local Entire guide if present, and
[Rust preview](rust-preview.md). Use the Go version in `go.mod` (1.27 on
the preview), CGO, C and C++ compilers, stable Rust and Cargo, Python 3.9+
and Git. Build the baseline with `python3 scripts/rust-preview.py build`.
This builds the local pair and runs smoke tests. It does not install a plugin.
Keep `entire-graph` and `standalone-graph` together in `dist/rust-preview/bin`.
No cache, Brain database, binary or temporary directory from the previous Mac
is required.

## First assignment

1. Inspect upstream changes and merge `origin/main` on the integration branch.
   At handover, upstream was `fe513566977b40e4b402c13603be661dce8311a2`.
   It had 217 commits absent from the tested code at `c1757016`. The two
   histories had three merge bases. A Git merge preview flagged `CHANGELOG.md`
   and five files under `internal/sem` — `provider.go`, `search.go`,
   `search_cache.go`, `search_store.go` and `types.go`. Recheck with the
   latest remote tip. No merge was performed during handover.
2. Keep upstream Go behavior as the reference. Both tips used schema 1.6,
   but `IdentityRevision` advanced from 11 to 18 on upstream. Preserve its
   identity and cache rules. Check Vue parsing, declaration locations,
   data-flow evidence merging, partial failures and source policies even
   where Git merges cleanly. Port missing behavior to `rust/graph-core`.
   Keep stable IDs, ordering, diagnostics and the no-egress contract intact.
3. Preserve the Go CLI, search, store and cache paths. Rust handles parsing
   and relation resolution when `ENTIRE_GRAPH_ENGINE=rust`. Review the
   production integration in `internal/sem` and `rust/graph-core`. The old
   experiments under `bench/` are historical. The latest export optimization
   in `internal/sem/rust_boundary.go` retains only source fields needed to
   attach evidence to external endpoints.
4. Add regression fixtures for every discrepancy. Compare the integrated
   Go path with an unmodified upstream Go build, then compare Rust with Go.
   Use identical source trees, checkout paths, profiles and policies for
   comparisons. Do not mask changes to records, ranking, IDs or diagnostics.

## Acceptance checks

Run the following from the integration checkout on a POSIX host. Use the
platform instructions in [Rust preview](rust-preview.md) for Windows.

```sh
set -eu
unset ENTIRE_GRAPH_ENGINE ENTIRE_GRAPH_RUST_BINARY
go test -count=1 -timeout 90m ./...
python3 scripts/rust-preview.py test
graph="$PWD/dist/rust-preview/bin/entire-graph"
out=$(mktemp -d)
for profile in syntax-only fast full; do
  for engine in go rust; do
    ENTIRE_GRAPH_ENGINE="$engine" "$graph" snapshot --repo . --no-cache \
      --no-network --profile "$profile" --format ndjson > "$out/$engine.ndjson"
  done
  cmp "$out/go.ndjson" "$out/rust.ndjson"
done
git diff --check
```

Use a committed integration tree for this comparison. The default snapshot
reads HEAD. Also exercise working-tree changes and a commit diff. Verify a
cold index, warm queries, missing-store repair and rollback by switching
Go → Rust → Go using the same cache directory. Each engine has separate
cache keys. An explicit Rust request must report a missing companion.

Report the integration commit, upstream commit, checks run, skips and any
remaining discrepancies. The standard release still ships Go only. A
feature-branch push alone does not run the [preview workflow](../.github/workflows/rust-preview.yml)
or [Go workflow](../.github/workflows/test.yml). Cross-platform CI, release
packaging, Windows arm64 support and a reviewed default switch remain
separate rollout work.

## Evidence from the tested preview

At `c1757016`, both application suites passed on macOS with 8,872 Go and
8,918 Rust-enabled test and subtest passes. All 144 Rust unit tests and
focused race checks passed. The full uncapped NDJSON exports matched P12
(`5c900825`) byte for byte and matched saved Production Go lengths and SHA-256
digests across 7,995,228,217 bytes. This evidence predates the upstream merge.

| Repository | Files | Combined peak export footprint, P12 → c1757016 |
|---|---:|---:|
| Angular 19 | 8,056 | 355 → 272 MiB |
| Kubernetes 1.32 | 17,394 | 1,044 → 737 MiB |
| Linux 6.12 | 74,021 | 9,832 → 6,700 MiB |

These are observations on a shared 24 GiB Apple M2 Mac. Linux retained
28,288 existing partial failures and an unsafe completeness rating.
The earlier cold-index CPU increase did not recur on Angular or Kubernetes.
The Linux cold-index comparison was stopped before completion, so the cause
remains unresolved. No CPU-specific change was made.
