# Standalone fast snapshot experiment

`standalone-graph REPOSITORY` reads the complete committed Git tree and writes
the ordered schema 1.6 NDJSON snapshot to stdout. The comparison target is
[Production Go](../rust-production/snapshot.go), which invokes
`sem.StreamSnapshot` with `ProfileFast`, `NoNetwork` and `MaxFiles: -1`.
Both drivers include Git reads, parsing, resolution, diagnostics, encoding and
a 256 KiB output buffer. Each starts in a fresh process with no graph cache.

## Results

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

This is a benchmark executable for committed-tree **fast** snapshots.
It does not replace the CLI, full-profile analysis, worktree mode, search,
SQLite storage or incremental caches. The semantic parser paths cover C/C++,
Go, JavaScript/TypeScript, Bash, Python, Rust, Perl, Ruby, Objective-C,
Protocol Buffers and YAML. Other inputs use inventory and format-specific
extraction. Production supports additional grammars. Route inference,
template handling, custom ignore policies, non-UTF-8 paths, and build tags
outside the tested host configuration may produce different results on
other trees. Use the parity gate when changing the corpus.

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
cargo build --manifest-path "$spike/Cargo.toml" --locked --release --offline
cargo test --manifest-path "$spike/Cargo.toml" --locked --release --offline
python3 -B "$driver/test_compare.py"
go build -buildvcs=false -o "$work/production" "$driver/snapshot.go"
python3 -B "$spike/test_snapshot.py" --go "$work/production" --rust "$spike/target/release/standalone-graph"
python3 -B "$driver/compare.py" --work "$work" --pairs 1 \
    --go "$work/production" --rust "$spike/target/release/standalone-graph" \
    "$angular" "$kubernetes" "$linux" > "$work/report.json"
```

The harness performs an untimed byte comparison for **every** tree before
starting any timed pair. It compares every timed stream again to the Go
reference and aborts on a mismatch. For a resumed run, `--references DIR`
accepts the same untimed Go output under `DIR/REPO_BASENAME.ndjson`.
These files are read only by the comparison harness. Each executable receives
only the repository path. The reference includes the absolute repository root,
so a checkout in another directory has a different stream digest.

The harness measures elapsed time and wait4 user plus system CPU seconds.
RSS is the operating system's peak resident memory in MiB, which does not
sum concurrent Git processes. Comparison, digesting and compilation are
outside the timed interval. Pair order alternates by repository.
