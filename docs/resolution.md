# Native resolution order and concurrency

The Rust provider and standalone snapshot share the following order. The full
profile runs all applicable passes. Fast skips full-profile analysis and
syntax-only bypasses semantic resolution. Inventory here includes source views,
declarations, file-local facts and manifest data.

| Pass | Reads | Produces | Scheduling constraint |
| --- | --- | --- | --- |
| Structure | Symbols and container names | Structural relations and updated container IDs | Finish before sharing the inventory |
| Route registration | Inventory and handler declarations | Handler edges, masks, handled names and diagnostics | Independent of Go value scanning |
| Go value scanning | Go source bytes for missing facts | File-local initializer and method-value sites | Concurrent with registration when capturing full-profile facts. Uncached streaming queries scan on demand |
| Language and module setup | Inventory, manifests and aliases | Language-specific relations, imports, template and Vue indexes | Preserve fixed emission order. Vue script members need module bindings |
| Go dispatch | Go declarations and registration masks | Receiver plans, method sets and implementation edges | Scan independent groups in parallel and merge in input order before comparing method sets |
| Workspace preparation | Modules, declarations, imports, exports and scope scans | SQL edges, JS constructors, namespace bindings, Python scopes and call indexes | Complete before per-file calls |
| Per-file resolution | Workspace indexes, masks, Go sites and dispatch | Imports, calls, value references, types, routes, data flows and diagnostics | Ordered. Svelte instances inherit module bindings and pending flows flush by file ordinal |
| Mounted routes, service bridges and Rust test scopes | Inventory, registrations and previously observed edges | Additional routes, service edges and scope-based TESTS | Finish observers after mounted routes and before name-based TESTS |
| Signature uses, parameter and return types, then name-based tests | Final symbols, module indexes, bindings and file-local generic scopes | USES_TYPE, PARAM_TYPE, RETURNS_TYPE and TESTS | Files are independent within each pass. Complete each pass in order to preserve evidence precedence |
| HCL, YAML and configuration | Files, symbols and configuration keys | Configuration relations | Preserve HCL then YAML then sorted file order |
| Similarity | Symbol spans and source | MinHash similarity edges | Preserve pair budget order. The provider releases files here |
| History | Commit history and resolved file inventory | Co-change edges or a warning | Standalone runs this last. The host handles history for provider requests |

## Worker budget and deterministic output

Resolution reuses the parser's effective worker count. The host derives it from
`GOMAXPROCS`, capped at eight and subject to available memory. A single worker
runs serially. During route registration, at most the remaining workers scan
Go values. They fill disjoint files' fact cells. Failed scans leave the cell
empty for the normal on-demand path. Only the main file pass resolves these
sites into relations. The scoped threads join before Go dispatch starts.

Signature workers share read-only lookup indexes. Worker *i* handles sorted
files *i*, *i + workers*, and so on, with exclusive access to their scope
state. A bounded queue per worker holds at most 64 messages. An end marker
also represents an empty file. The caller drains one file from each queue in
turn, keeping the serial order even if later files finish first. Only the
caller writes to the reducer. The scope joins all workers before advancing
to the next pass.

## Reproduce the benchmark

Run `mise run build`, then `python3 scripts/benchmark-resolution.py` on a
machine with at least eight available cores and sufficient free memory.
The script measures `phase_timings_ms.resolution` from forced full-profile
indexes of the same committed tree, each with a fresh cache. It compares
the median of three one-worker measurements to ten eight-worker measurements.
Every compressed snapshot must match the first one-worker SHA-256 digest,
and the median speedup must be at least 1.5×. The separate generation marker
changes on each publication and is excluded.
