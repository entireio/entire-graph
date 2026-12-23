# Entire Brain and Entire Graph boundaries

entire-graph is a **provider**: it turns a repository revision or working tree into a typed,
no-egress snapshot and answers ranked queries over it. Entire Brain is the **consumer**: it ingests
that snapshot alongside durable facts, sessions and checkpoints, and is where knowledge that is
not reproducible from repository state belongs.

The line is not organizational; it is a property of the artifact. Facts derived from one requested
repository state belong here, including explicitly labeled co-change relations from bounded Git
history anchored at a revision. State accumulated across repositories, users, or independent runs
belongs to Brain. Hidden provider state would make identical requests produce different results and
weaken every downstream claim built on them.

This file exists so the items below are not re-litigated each time a competitor ships one.

## The verdicts

### Client integration and MCP — **the calling application's job**

Graph exposes a local CLI, [NDJSON snapshots](snapshot-format.md), and a
[read-only SQLite store](store-contract.md) for committed-tree lookups.
Brain consumes Graph data alongside its retained memories and history.
Use the Brain CLI for that context. Brain
[removed its local MCP server](https://github.com/entireio/entire-brain/blob/22e5bdfa9ea6fced2d05dad8eaceed959581ad38/CHANGELOG.md#L336),
and Graph has no MCP server. Client lifecycle and access policy belong in the
integration that invokes these tools.

### Multi-repo / cross-project graph — **Brain's job**
Graph indexes one repository at a time. Its [cache identity](operations.md#cache)
depends on the requested tree and indexing policy. Combining repositories
requires a separate decision about which revisions to include. A merged
cross-project graph is inherently a continuously reconciled store — Brain's shape, not a
provider's. The provider's contribution is that its snapshots are cheap to ingest and its symbol
IDs are stable, so N of them can be merged upstream.

### save-result / reflect feedback loop — **Brain's job**
A feedback loop is memory: outcomes recorded per user over time, decayed, corroborated, and fed
back as a ranking overlay. Landing that here would make search results depend on who ran it and
what they clicked last week — the exact opposite of the determinism the schema contract and every
benchmark claim rest on. Brain is the correct home precisely because it is allowed to be stateful.
If a learned overlay ever influences provider ranking, it must arrive as an explicit input to a
query, never as hidden local state.

### Human dashboards beyond a markdown report — **neither / not worth it**
`index --report GRAPH_REPORT.md` is now in the provider, and it is the right amount: a
deterministic, diffable, committable projection of a snapshot the tool already has in memory, which
lets a human judge the tool in thirty seconds. An interactive HTML force-graph is not that. It is a
UI product with its own rendering and performance envelope, it is unusable at the node counts this
graph reaches on a real monorepo, and Brain's web surfaces are where an Entire user is already
looking at their code. Building one here would be the most visible and least useful thing in this
document.

### Per-file incremental invalidation — **graph's job, not done yet**
Tree-hash keying means a one-character commit pays a full rebuild. That is a provider concern
(cache correctness and reuse of repository-derived facts) and it is the highest-value unbuilt item
on this side of the line. It is unbuilt, not declined.

### Watch mode / daemon — **neither / not worth it**
Explicitly declined, and the reasoning holds: re-running `index` *is* the refresh, a changed tree
misses the cache by construction, and a daemon would add an authoritative mutable process where
the provider currently has only rebuildable derivative caches.

### Named per-host installers — **graph's job, not done yet**
`setup` writing `AGENTS.md`/`CLAUDE.md` already covers the instruction-file hosts implicitly.
Per-host installers are cheap, additive, and a real distribution win; they are simply not
architecture, so they queue behind product behavior.

## One-line test for anything new

Would this make two identical requests differ, or require mutable state that outlives one command?
If yes, it is Brain's. If no, it is arguably ours — and then the only question is priority.
