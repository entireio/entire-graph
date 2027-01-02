# Rust graph core

The Go host and the standalone executable both use this library for all
66 registered languages. The [host](../../../../internal/sem/core_identity.go)
checks the companion's identity before sending it source. An incompatible
worker fails the request. To roll back, use the previous release.

## Ownership

* `internal/identity/families.txt` maps every revisioned language to one
  family. The Rust build generates the extraction, symbol and call dispatch
  tables from that mapping. Inventory-only formats use the document reader.
* `input/` and the provider read and classify files. `scheduler.rs` schedules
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

Each language supplies its projections and binding policy. All files
participate in the same project passes.

Explicit committed-tree indexes can restore unchanged declarations and
file-local facts from a matching cache entry. Source bytes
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
