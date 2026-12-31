# Family engine

The [host selector](../../../../internal/sem/next.go) applies the rollout
defaults before launching the companion. A named list replaces the defaults.
See [family engine selection](../../../../docs/operations.md#family-engine-selection)
for the current set, health report and rollback.

The standalone binary selects one engine before reading a request. With
`ENTIRE_GRAPH_NEXT` unset or set to `off`, it calls the production library.
Set it to `all` or a comma-separated set of family names such as `go,python`
to use this tree. The Go host verifies the companion's registry before
starting an opt-in request and keeps explicit indexes separate by route.

## Ownership

* `internal/identity/families.txt` maps every revisioned language to one
  family. The Rust build generates the extraction, symbol and call dispatch
  tables from that mapping. Inventory-only formats use the document reader.
* `input/` and the provider read and classify files. `inventory.rs` schedules
  extraction and commits diagnostics in inventory order. A worker owns the
  tree until it has produced the file's projections.
* `lang/<family>/extract.rs` registers source views and selects the family's
  walkers. Family modules compile in the scope of their consuming stage, so
  syntax nodes stay private to extraction. Use `symbols.rs` for identity and
  ownership rules and `calls.rs` for overrides of the shared binder.
* `facts/` and `intern/` assign request-local names and positions. Published
  IDs come from `emit/symbols.rs`. A missing projection allows a fresh read.
  A successful empty projection is an answer.
* `link/mod.rs` orders cross-file operations. Project passes and file-local
  preparation can run concurrently. The workspace binder owns mutable
  indexes and commits results in order. Observers consume contributions
  before the writer applies the output format.

A mixed request uses the same family readers for declarations throughout.
Selected families provide their projections and binding policy. Unselected
families use the compatibility binding policy in `link/adapter.rs`. All
files participate in the same project passes. The production engine never
runs as a second resolver inside the request.

Explicit committed-tree indexes can restore unchanged declarations and
file-local facts from a previous build of the same route. Source bytes
still arrive for every file. On the full profile the
[resolution plan](incremental.rs) rebuilds workspace dependencies and
checks each file's prior answers against them. A validated file replays
its rows through the same ordered consumers. A changed answer triggers
fresh resolution. Recovery, masked source, header
contexts and on-demand readers can require additional parses. A matching
index can serve ordered snapshot streams. Use `--no-cache` for a fresh
snapshot.

See the [shared implementation notes](notes/README.md) for the handoffs
between extraction, recovery, resolution and corpus replay.
