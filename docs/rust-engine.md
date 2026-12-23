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
Release builds and `scripts/install-local.sh` embed the matching companion
and its build digest. The status line and cache lookups use that digest
without extracting the worker. Before execution, the CLI verifies the
worker against it. If a sibling is absent or stale, the CLI writes a
private `standalone-graph-<digest>` executable beside the installed CLI.
It repairs corrupt private copies and leaves unrelated siblings intact.
First installation of the private copy requires a writable directory with
hard link support. For a read-only installation, unpack the full archive.
After an upgrade, older digest-named copies can be removed when those
versions are no longer running.

## Intentional call and import differences

Rust filters call-like text in SQL comments and literals, C
prototypes and unreachable statements, Clojure quoted and discarded forms,
and PHP first-class callable references. TypeScript dynamic imports in text
or comments produce no import edge. Rust also separates C# declarations on
one line and respects Kotlin lambda parameters and Python import rebinding.

In the multilang-relations fixture, the Kotlin declaration
`class Session(val token: String)` does not instantiate `Session`.
Both engines use one golden file. The test requires the exact extra Go
`CONSTRUCTS` record from `Session.token` to `Session` and checks that Rust
omits only that record, with matching changes to the relation counts.

In Python, Rust assigns a nested function's calls to that function. Decorators
and default arguments still execute in the enclosing scope. In the
`TestRustMixedLanguageWorkerOrder` fixture, Go emits three additional `CONSTRUCTS` edges in
both fast and full profiles. They originate in `notifications.py` from
`outer`, `Captured.invoke` and `Separate.notify`. Full mode also links
`nested.py`'s `outer` to `main.py`'s `run` because the nested class declares a
method named `run`. The test verifies the exact Go records, their absence in
Rust and both raw summaries before comparing the remaining stream byte for
byte. Syntax-only output still matches in full.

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
Rust output. The provider, mixed-language and Vue helpdesk examples keep
their full-profile streams in `testdata/rust-*.ndjson.golden` for review.
Other worker-order cases pin the record count and SHA-256 of the normalized
Rust stream in `rust-streams.golden`.
These checks include diagnostics and relation evidence. For a readable
fixture, a mismatch reports the first differing line and a short excerpt
from both streams. Digest mismatches print the actual stream. Review the
output before accepting a change. To update a single
stream fixture on Unix, run its test with `-update`, as in the second
command below.

```sh
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test ./internal/sem \
  -run '^(TestProviderGoldenSnapshots|TestRustChangeParserGolden)$' -update
ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" go test ./internal/sem \
  -run '^TestRustMixedLanguageWorkerOrder$' -update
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
