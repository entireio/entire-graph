# Phase 1 integration notes

Each lane maintains its own handoff. Put assumptions other stages rely on here
before changing an interface.

| Lane | Shared contract |
|---|---|
| [Extraction](extraction.md) | Source trees, scopes, call sites and projection ownership |
| [Source views](views.md) | Header contexts, recovery and source positions |
| [Linking](linking.md) | Shared indexes, member lookup and ordered resolution |
| [Integration](integration.md) | Registration, route selection and fixture replay |

All lanes use the same [family registry](../../../../../internal/identity/families.txt).
The [build script](../../../build.rs) discovers optional stage files in each
family folder. It generates dispatch for call sites, binding, members, type
signatures and symbol rules. Keep defaults in the consuming stage and
overrides under the family that owns them.

The [SQL dialect baseline](sql-dialects-baseline.md) records what both routes
report for each dialect before the family gains dialect support.
