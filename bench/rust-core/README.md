# Experimental graph core

This local experiment has two modes. Both use a compact Rust graph and
a Go control with the same layout. Neither executable is required to build
or run Entire Graph.

* [Source mode](SOURCE.md) reads raw Git blobs and builds relations
  independently in Rust and Go using the same native Tree-sitter grammars.
  See [end-to-end measurements](SOURCE_RESULTS.md).
* Projection mode below uses the existing Go provider to parse a committed
  tree and resolve relations once. The standalone executables use only
  their standard libraries in this mode.

## Run it

From the repository root, with the usual Go build prerequisites, Rust 2024
edition support and Python 3.9+ on macOS or Linux, run the following in one
shell. Substitute another local repository for `.` on the export line to
change the input. All build commands are local and the exporter uses HEAD.

```sh
set -eu
work=$(mktemp -d)
spike=bench/rust-core
go build -o "$work/export" "$spike/export.go"
(cd "$spike/go-control" && go build -o "$work/go-control" .)
cargo build --manifest-path "$spike/Cargo.toml" --locked --offline --release --target-dir "$work/target"
rust="$work/target/release/rust-core"

"$work/export" . > "$work/graph.egr" 2> "$work/summary.json"
"$rust" < "$work/graph.egr"
"$rust" neighbors StreamSnapshot < "$work/graph.egr"
python3 "$spike/compare.py" --go "$work/go-control" --rust "$rust" \
    "$work/graph.egr" StreamSnapshot BuildProviderSnapshotWithOptions missing
```

Check the export exit status and read `summary.json` for the provider's
diagnostics and partial failures. The fast profile runs without a file count
limit. Normal ignore, file size and parsing rules still apply. The exporter
also supports a direct pipe into either engine. Keep generated graphs outside
version control since they include repository identifiers.

## What this measures

The executables intern stable IDs as dense 32-bit integers. Each builds a
short-name index and compressed sparse row arrays for outgoing and incoming
edges. Outgoing entries retain relation types. Incoming entries contain only
source IDs. Parallel edges, self-loops and repeated names are preserved.
The two-hop breadth-first walk starts at all definitions of a name, visits
outgoing neighbors before incoming ones, and returns a node at its earliest
depth. All edge types participate, including file definitions and imports.
A high-degree file can therefore connect many symbols.

* With no arguments the command prints counts of distinct nodes, symbol
  records and edges.
* `neighbors NAME` prints depth and original ID separated by a tab. Percent signs
  and bytes outside printable ASCII use uppercase percent encoding.
* `query NAME...` emits one line per name with the three layer sizes and an
  FNV-1a 64-bit checksum over the visited little-endian 32-bit node numbers
  in discovery order. Node numbers are local to the input stream.
* `dump` emits the topology grouped by UTF-8 symbol name, then by first-seen
  source ID, with ties in input order. This lets two engines compare every
  typed edge and symbol mapping. Replaying a dump can change the original
  encounter order and dense numbering.

The comparison script checks counts, SHA-256 of both dumps and the query
results before timing. Timed runs alternate execution order and report
individual values and medians. A fresh process reads the fixture, builds its
indexes, traverses the requested names and exits. Timings include process
startup and teardown. Source parsing, relation resolution and fixture export
are outside the measurement. The Go control uses the same compact layout
as the Rust prototype. Production `index`, `query` and `neighbors` do more
work, including metadata, cache handling, ranking or filtering. These figures
cannot predict an end-to-end speedup.

## Private fixture format

The ASCII header `EGR1` is followed by tagged records and a mandatory single
zero byte at EOF. Each tag is one byte. Tag 1 has fields (symbol ID, short
name). Tag 2 has (source ID, target ID, relation type). Each field is a
little-endian unsigned 32-bit byte length followed by UTF-8, at most 16 MiB.
Only a short name may be empty. Node IDs are assigned on first encounter
in stream order, including file and external endpoints referenced by edges.
The projection omits isolated file and external records, symbol bodies,
locations, signatures, evidence, confidence and other relation metadata.
The provider's public schema and identity rules are unchanged. Use trusted
local input that fits in memory.

## Tests

```sh
(cd bench/rust-core && cargo test --offline --locked)
(cd bench/rust-core/go-control && go test -race ./...)
```

## Initial measurements

[Benchmark results and interpretation](RESULTS.md) cover Linux 6.12,
Angular 19.0.0 and Kubernetes 1.32.0.
