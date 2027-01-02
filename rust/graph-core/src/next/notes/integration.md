# Integration and replay

## Request ownership

The [entry point](../../main.rs) chooses the production library unless
`ENTIRE_GRAPH_NEXT` selects family mode. The [Go host](../../../../../internal/sem/next.go)
checks the manifest against the companion and separates cache keys
by selection and companion digest. A bundled release keeps its production
cache when only the experimental implementation changes. The experimental
route always includes the exact companion digest, even in releases.
Keep the same public IDs on both paths.

A mixed request builds one inventory, uses family declaration readers for
every file and shares the [ordered link transaction](../link/mod.rs).
Unselected families use the [compatibility policy](../link/adapter.rs)
for call binding. Only selected readers eagerly project their source trees.
Never combine finished graphs or reorder duplicate edges before observers
finish.

## Module boundaries

The [companion entry point](../engine.rs) compiles a separate crate root.
The [input reader](../input/mod.rs) owns Git and file classification,
including the Blade style exception. The [scheduler](../scheduler.rs)
only distributes extraction work. Its tasks never run Git.

The crate names expose interfaces that shared sources and restricted Rust
visibility paths use. `crate::syntax` refers to [extraction](../extract/mod.rs)
and `crate::edges` to [workspace resolution](../link/workspace.rs).
`crate::inventory` names the input reader. The document adapter is
[`crate::fallback`](../extract/documents.rs) and the native header classifier
is [`crate::c`](../lang/c_family/headers.rs). These names resolve within the
selected crate. The [signature masking policy](../../syntax/secrets.rs)
and its tests compile against each crate's own parser and entity types.

## Signature types

[Type policies](../link/signature.rs) separate result syntax, extension
receivers and visibility from candidate selection. Runtime compatibility
for test naming is broader than type visibility. For example, Visual Basic
and C# share a test runtime, while a C# signature cannot bind a Visual Basic
type by name alone. Preserve the directional C, Objective-C and Swift rules
in the [native policy](../lang/c_family/type_policy.rs).

## Comparing the two routes

Run `go run ./tools/mergebasecompare families` from the root after building
the matching host and companion. The [comparison tool](../../../../../tools/mergebasecompare/families.go)
checks complete ordered streams for syntax-only, fast and full. It rejects
a host that silently ignores the switch. Four invalid ignore-file fixtures
produce whole-input refusals. These count as one result per profile, with
no preceding output. Other nonzero exits and missing summaries fail the run.

The [pull request parity job](../../../../../.github/workflows/family-parity.yml)
runs fresh, cached and one-file edit comparisons. The
[local instructions](../../../../../tools/mergebasecompare/README.md#pull-request-family-parity)
explain how to run a subset and how to interpret per-family counts for
mixed fixtures. To exercise multiple selected families together, run

```sh
go run ./tools/mergebasecompare families --next c_family,go,javascript,python \
  sem/multilang-relations cases/desktop-bridge-invoke-command \
  cases/matlab-objc-mixed cases/objcpp-mixed cases/test-link-cross-language
```

## Incremental indexing

An explicit `index --head` can reuse a complete tree or restore file-local
declarations for an edit. The [host](../../../../../internal/sem/index_extraction.go)
checks source, path, classification, identity and policy. Fast and full
profiles also require [file-local facts](../provider/cache.rs). Syntax-only
uses declarations alone. The companion captures eligible files before
workspace aliases and resolution, so an edit can invalidate a reference in
an unchanged caller. Missing or over-budget projections
can require fresh work.

Full committed indexes also retain ordered resolution fragments. The
[planner](../incremental.rs) always checks the current file's source. The
additional inputs depend on the reader.

* Go and Rust check candidate buckets, including empty answers and inferred
  test names. Go checks package and initializer references. Rust checks the
  current module registry. With the Rust family selected, each lookup
  also checks the files defining that macro name and whether each definition
  can shadow a call outside its block. This includes names inside functions.
  Changing unrelated code in a macro's file preserves these answers.
  Unselected Rust files and failed projections retain the whole-source
  check for potential macro definitions.
* Declaration readers check the ordered set of paths, IDs, signatures,
  owners and positions. Some also check module projections such as Lua
  exports, Dart library membership or shell imports. A body-only edit can
  leave all these inputs unchanged. Moving a declaration can affect ordering.
* Where resolution can inspect another file's implementation, the dependency
  includes its source or a conservative projection. This can invalidate an
  entire family. A manifest, alias or skipped source change can still require
  a complete pass.

Disk-backed routed indexes use a smaller pack when the host reports enough
headroom. The host keeps at most 1/16 of the reported growth allowance, up
to 32 MiB of payload, and sends that budget to the companion. It skips the
additional resume journal for this path. Very large inventories or little
available memory still use streaming without an extraction pack.

[Owner selection](../facts/structural/cache.rs) independently checks
ordered candidates, partial declarations and current anchors. Registration
runs before file replay so changes to handled routes and masks can still
invalidate hits. The linker drains each pass at its original position and
recomputes streaming flow positions. Observers see both new and replayed
rows. Similarity reuses local sketches and rebuilds the global bands and
pair budget. A missing fragment is a local miss unless a project pass
requires the complete group. Each project stage uses one ordered fragment
on its first eligible input. The anchor also checks external inputs such as
Gradle build paths, script targets and Markdown's project-wide names. Publication revokes answers after a workspace
failure. The host can retain the underlying file facts.

`files_reused` counts extractions. `files_resolved` counts files requiring
fresh resolution in the full index path. A low count still includes the
cost of rebuilding shared indexes, processing global passes, checking
dependencies and publishing the index.

A cache-enabled snapshot can [replay](../../../../../internal/sem/index_stream.go)
an explicit index in stream order. Separate cache keys also apply to
standalone record writes and automatic query overlays. For an edit, require
a new tree, a whole-index miss, and positive file reuse. Verify the index
replay against a cache-free build. A whole-index hit on an exact revert
exercises another path.

Each family selection publishes its SQLite store under its own cache key.
Resolve the descriptor for the current selection on every operation, then
check the entry digest on the open connection as specified in the
[store contract](../../../../../docs/store-contract.md). Even identical
snapshots can have different paths.

The [comparison tools](../../../../../tools/phase2/README.md) exercise the
restored accuracy changes. These can intentionally change records on the
selected route relative to production. The parity guard still reports such
differences. Replay within a route must preserve the fresh stream exactly.

## Compiler observations on the opt-in route

* C++, C#, Kotlin and Swift use family-specific primitive types to distinguish
  numeric literal overloads. C# and Kotlin also recognize ordinary quoted
  string literals without escapes or interpolation. The direct-call resolver
  can refine a grouped spelling only when every visible call selects the same definition. C++
  has separate call offsets. Neither path implements general conversion
  ranking or template deduction.
* Rust treats an unambiguous standalone entry point as a crate root.
  Conditional or duplicate standalone child paths block resolution. The
  resolver distinguishes block-local definitions from exported macros.
  Simple local macros with only empty or unit expansions can suppress
  spurious calls in unread arguments. No general macro expander runs.
* QML functions bind within a component and EJS functions within one
  script projection. The resolver keeps lexical shadowing and separate
  script environments when joining local calls.

The [reference probes](../../../../../tools/phase2/oracles/README.md)
record disagreements on both routes. Public snapshots and replay retain
record order. The fixtures are independent of the provider and run only
when explicitly requested.
