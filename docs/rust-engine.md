# Rust graph engine

Rust is the default and the only maintained parser and relation resolver.
Make engine changes in `rust/graph-core`. The Go CLI still selects the
repository view, enforces input policy, reads Git history, handles the
public formats, and manages search, storage and caching.

The CLI runs `standalone-graph` beside `entire-graph` (both with `.exe` on
Windows). Keep both executables from the same build together. Graph does
not search PATH or the repository for a worker. The CLI supplies source
through private local pipes. No runtime downloads are needed.

The Entire index installer extracts only the CLI from the archive.
Release builds also embed the matching companion. If the sibling is
absent, the CLI writes a private `standalone-graph-<digest>` executable
beside the installed CLI on first use. It verifies the digest before
reusing that file. This requires a writable installation directory that
supports hard links. For a read-only installation, unpack the full
archive. After an upgrade, older digest-named copies can be removed
when those versions are no longer running.

## Build and verify

Use Go 1.27.5 or newer with CGO, stable Rust and Cargo, Python 3.9 or
newer, Git, and native C and C++ compilers. On Windows amd64 install
MinGW and the `stable-x86_64-pc-windows-gnu` Rust toolchain. The build
uses vendored grammars and the Tree-sitter module pinned in `go.mod`.

```sh
mise run build
./entire-graph symbols --repo . --worktree
mise run check
```

Without mise, build the companion and CLI in the repository root. Test
binaries live in temporary directories, so pass an absolute path to the
trusted companion for direct Go tests. On Windows append `.exe`.

```sh
python3 scripts/graph-core.py build
go build -o entire-graph ./cmd/entire-graph
python3 scripts/graph-core.py smoke
python3 scripts/graph-core.py test
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test -timeout 30m ./...
```

The provider fixtures in `internal/sem/testdata/fixtures` and the change
parser fixture in `internal/sem/testdata/rust-change-parser.golden` record
Rust output. Inspect the differences before accepting an intentional
behavior change. To regenerate these fixtures on Unix, run

```sh
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test ./internal/sem \
  -run '^(TestProviderGoldenSnapshots|TestRustChangeParserGolden)$' -update
git diff -- internal/sem/testdata
```

## Rollback and caches

With `ENTIRE_GRAPH_ENGINE` unset, empty or set to `rust`, analysis requires
a working companion. An explicit `ENTIRE_GRAPH_RUST_BINARY` takes
precedence over sibling discovery and the embedded copy. Set `ENTIRE_GRAPH_ENGINE=go`
to select the frozen Go implementation explicitly. It works without a
companion and receives no new graph features. Unset the variable to return
to Rust.

The engines use separate cache keys, including for SQLite stores. Rust
keys include a digest of the executable. Changing engines or replacing
the companion with different bytes can cause a cold lookup. Rebuild the
selected engine's committed index before using `store` or `context`.
Switching back requires no deletion or migration.

## Release targets

Native release archives contain both executables for Linux and macOS
on amd64 and arm64, and Windows on amd64. Windows arm64 releases end
with this change because there is no supported native Rust companion
for that target. See [Operations](operations.md) for packaging details.
