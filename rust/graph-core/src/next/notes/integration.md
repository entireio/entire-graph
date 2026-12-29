# Integration and replay

## Request ownership

The [entry point](../../main.rs) chooses the production library unless
`ENTIRE_GRAPH_NEXT` selects family mode. The [Go host](../../../../../internal/sem/next.go)
checks the manifest against the companion and separates explicit index keys
by selection and companion digest. Keep the same public IDs on both paths.

A mixed request builds one inventory, uses family declaration readers for
every file and shares the [ordered link transaction](../link/mod.rs).
Unselected families use the [compatibility policy](../link/adapter.rs)
for call binding. Only selected readers eagerly project their source trees.
Never combine finished graphs or reorder duplicate edges before observers
finish.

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

Real repositories and rollout decisions belong to Phase 2.

## Phase 1 results

The build at `98b5bac88` registers 66 languages in 32 families. The mixed
selection `c_family,go,javascript,python` matched production on all 1,129
rows from 15 streams. To exercise the same boundaries, run

```sh
go run ./tools/mergebasecompare families --next c_family,go,javascript,python \
  sem/multilang-relations cases/desktop-bridge-invoke-command \
  cases/matlab-objc-mixed cases/objcpp-mixed cases/test-link-cross-language
```

With all families enabled, the ordered replay matched production on all
5,604 fixture/profile pairs. Each route produced 840,019 rows, including
12 whole-input refusals. The 1,868 fixtures comprised 1,836 corpus cases
and 32 provider fixtures. This result covers public snapshot output on
these inputs. It makes no performance claim and does not cover every
possible mixed family selection.

## Incremental indexing

An explicit `index --head` can reuse a complete tree or restore file-local
declarations for an edit. The [host](../../../../../internal/sem/index_extraction.go)
checks source, path, classification, identity and policy. Fast and full
profiles also require [file-local facts](../provider/cache.rs). Syntax-only
uses declarations alone. The companion captures eligible files before
workspace aliases and resolution, so an edit can invalidate a reference in
an unchanged caller. All cross-file resolution runs again. Missing or
over-budget projections can require fresh work.

A cache-enabled snapshot can [replay](../../../../../internal/sem/index_stream.go)
an explicit index in stream order. Family selection still bypasses standalone
record writes and automatic query overlays. For an edit, require a new tree,
a whole-index miss, and positive file reuse. Verify the index replay against
a cache-free build. A whole-index hit on an exact revert exercises another
path. See the [comparison tools](../../../../../tools/phase2/README.md).
