# Rust core preview

The default engine is Go. The preview pairs the same Go CLI with a local
Rust companion for parsing and relation resolution. The CLI still selects
the repository view, applies input policy, reads Git history, writes the
public formats and manages search and storage. Preview builds never install
a plugin or change the release channel.

## Try it in a checkout

Use the repository's Go toolchain with CGO, stable Rust and Cargo, Python
3.9 or later, Git, and native C and C++ compilers. Build dependencies may
be fetched at build time. The companion uses the pinned Tree-sitter module
and vendored grammars, with no runtime downloads. Run from the checkout root.
On Windows amd64, use MinGW with the Rust
`stable-x86_64-pc-windows-gnu` toolchain and set
`RUSTFLAGS=-C link-arg=-static` as in the preview workflow.

```sh
(
  set -eu
  unset ENTIRE_GRAPH_ENGINE ENTIRE_GRAPH_RUST_BINARY
  mise run build:rust
  graph="$PWD/dist/rust-preview/bin/entire-graph"
  out=$(mktemp -d)
  echo "Comparing snapshots in $out"
  for profile in syntax-only fast full; do
    for engine in go rust; do
      ENTIRE_GRAPH_ENGINE="$engine" "$graph" snapshot --repo . --no-cache \
        --no-network --profile "$profile" --format ndjson > "$out/$engine.ndjson"
    done
    cmp "$out/go.ndjson" "$out/rust.ndjson"
  done
  rm "$out/go.ndjson" "$out/rust.ndjson"
  rmdir "$out"
)
```

The loop compares uncached snapshots of the committed tree byte for byte.
Use the same checkout, file policies and profile for both engines. Compare
working-tree changes separately with `--worktree`. Add a regression fixture
for any difference in identifiers, record order, evidence or diagnostics.

The Python build command is `python3 scripts/rust-preview.py build`. The two
executables must stay together, named `entire-graph` and `standalone-graph`
(with `.exe` on Windows). Run the pair directly and keep the normal plugin
installed. A test harness can set `ENTIRE_GRAPH_RUST_BINARY` to an absolute
path to a trusted companion built from the same revision. The CLI does
not search the current directory or PATH for this executable.

## Roll back

Unset `ENTIRE_GRAPH_ENGINE` or set it to `go`. The normal engine works
without the companion. An explicit Rust request fails on a missing or
incompatible companion when analysis runs. Each engine has separate
cache keys, including SQLite stores. Rust keys include a digest of the
companion executable, so replacing it with different bytes selects a new
cache. Rebuild the selected engine's committed-tree index before using
`store` or `context`. To check rollback, use one cache directory for Go,
then Rust, then Go again. Verify cold indexing, warm queries and missing
store repair. Switching back requires no cache deletion or migration.

## Validation and packaging

* `mise run test` runs the existing Go suite. Leave the engine unset.
* `mise run test:rust` builds the pair, checks all three snapshot profiles
  and a commit diff against Go, runs Cargo tests, and selects Rust for the Go test suite.
  Direct unit tests of Go internals still exercise those implementations.
* `mise run package:rust` produces a native archive under `dist/rust-preview`
  with both executables, notices and a separate SHA-256 checksum file.
  Run `shasum -a 256 -c checksums.txt` or `sha256sum -c checksums.txt` in
  that directory. The archive is an unsigned local preview. The standard
  release workflow only packages the Go executable.

The Rust preview workflow runs the full integration suite on Linux amd64.
Every archive target also runs the provider and change parser parity
tests against its native companion before packaging. These targets cover
Linux and macOS (amd64 and arm64) and Windows amd64 (GNU toolchain).
Windows arm64 remains Go-only pending a compatible Rust and native
grammar toolchain and native parity checks. CI failures block promotion.
Before any default change, verify all release targets, compare complete
outputs on representative large
repositories, review wall time, CPU and peak memory of **both processes**,
and rehearse rollback with warm caches. Keep Go available until those
checks pass and a default change is reviewed.
