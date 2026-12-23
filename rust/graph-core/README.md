# Graph core

The `graph_core` library parses source files and resolves relations. Its
`standalone-graph` executable serves two private protocols used by the Go host
and can also stream an uncapped snapshot of a committed Git tree.

## Build and test

Use a stable Rust toolchain, a C/C++ toolchain, and the pinned Tree-sitter
module from the root `go.mod`. The grammar build reads local sources under
`internal/sem` and the unpacked module. With Go dependencies already installed,
run from the repository root with the following commands.

```sh
export TREE_SITTER_DIR="$(go list -m -f '{{.Dir}}' github.com/smacker/go-tree-sitter)"
cargo build --manifest-path rust/graph-core/Cargo.toml --release --locked
cargo test --manifest-path rust/graph-core/Cargo.toml --release --locked --features parity
```

Without a Go installation, set `TREE_SITTER_DIR` to the unpacked pinned
module directory containing `api.h`. Cargo also accepts `--offline` when its
dependencies are cached. Leave the default `standalone` feature enabled.
The `parity` feature adds a test-only parser command.

## Interfaces

* `graph_core::snapshot(repo, profile, writer)` emits NDJSON from HEAD. Select
  `Profile::Fast` or `Profile::Full`. The CLI equivalent is
  `standalone-graph [--profile fast|full] REPO`, defaulting to fast.
* `--provider-v2` accepts a host-selected inventory and supports syntax-only,
  fast and full analysis. The host owns repository policy and public output.
* `--parse-v2` accepts a series of per-file requests for change analysis.

The private transports are versioned separately from the public NDJSON
schema. Their implementations live in [provider.rs](src/provider.rs) and
[raw.rs](src/raw.rs). See the [Rust preview guide](../../docs/rust-preview.md)
for building the CLI and checking both protocols against Go.
