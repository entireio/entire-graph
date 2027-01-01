# Read-only store contract for local consumers

`entire graph store --repo <checkout> --profile full` resolves the search store
for the checkout's committed HEAD and current provider/policy identity. It never
builds an index. `--ignore-file` and `--include-file` select the same policy variant
as `graph index` and `graph context`. Build using `graph index --head` when no
store exists.

The store is written by default: `graph index --head`, and a cold `--head`
lookup (`def`, `neighbors`, `impact`, `explain`) that persists a complete entry,
write it beside the gz entry. `ENTIRE_GRAPH_SEARCH_STORE` set to `0`, `false`,
`off`, `no` or the empty string disables automatic store reads and writes.
With the variable unset or any other value, both are enabled. Explicit
`graph store` and `graph context` requests can still read an existing store
with automatic use disabled. With it enabled, `graph index --head` rebuilds
a missing, stale or undecodable store from the entry on a cache hit.
If the entry lock is busy or inaccessible, the hit still succeeds.
A readable store reports `cache_hit`. With automatic use disabled, the
mode stays `disabled`. Neither case adds a warning. If an enabled store
needs repair and the lock is busy, `W_SEARCH_STORE_UNAVAILABLE` reports
the deferred repair. Run `graph index --head` again to retry.
If the store write fails during this repair or a cold build by `index`,
a `--head` lookup or `query`, the command still succeeds. Its `warnings` carry
`W_SEARCH_STORE_UNAVAILABLE` with the reason (`explain`'s `warnings` is present
only when it carries one); lookups then take the full snapshot load. After a
search-store version bump, an existing store is treated
as missing: lookups fall back to the full snapshot load (correct, slower) until
`graph index --head` or the next cache-miss write rebuilds the store.

The JSON descriptor carries `contract_version: 1`, an absolute `path`,
`entry_digest`, indexed `commit` and `tree`, a provider `header`, and file/symbol/
relation counts. A missing or incompatible entry yields `store_unavailable:true`.
Consumers must resolve per operation, open SQLite with `mode=ro&immutable=1`, and
compare the JSON-encoded `meta.entry_digest` on that connection to the descriptor
before reading. Publication replaces the file atomically; a digest mismatch is a
retryable resolution race. Never persist the path as a portable artifact.

Graph keeps the three newest entries per repository by default. Local
worktrees share the limit through the worktree registry in their common Git
directory. Hosted repositories retain their repository key and checkout
scope. The recency window stops before the next entry would take it over
1 GiB, always admitting the newest entry. A store's modification time and
size determine its place. A snapshot without a store uses its own.

For older entries without retention metadata, Graph reads the stored
identity before adding the current checkout, even on a forced rebuild.
A verified hit or replacement repairs damaged counts with the snapshot's
totals. Shared local entries retain a separate copy of the owner list.

For an older hosted snapshot without a store, the checkout scope can
follow all the records. Once a publication starts reading that identity,
it checks the full snapshot and saves the repository key, scope and tree
in the counts file. Later publications use those fields without scanning
the records again. The snapshot's own modification time still determines
its place in that scope's window. A verified local snapshot without a
scope uses its recorded checkout path, even during hosted publication.

If verification fails or ownership cannot be saved, Graph keeps the
verification result separately from the counts. Hosted publication skips
decoding the same snapshot again. For a verified snapshot, it retries
ownership recovery without overwriting unreadable local claims. A change
in snapshot size or modification time triggers fresh verification. A store
that arrives later takes precedence. Cancellation leaves verification
eligible for retry.

Three slots leave room for two recent ancestors in a single checkout.
Graph also keeps the entry being published and every policy variant for
the publishing checkout's HEAD tree. For local repositories the same
protection extends to each linked worktree's HEAD. These exceptions can
exceed both limits. Set `ENTIRE_GRAPH_SEARCH_STORE_KEEP` to change the
count. Zero or a negative number disables automatic entry eviction and
worktree reclamation within the current version.

A local index records consumers in the counts file using their Git
administrative directories. If the list exceeds the counts file limit,
the counts file points to a same-key ownership file. Moving a linked
worktree preserves its identity. When independent repositories share a
snapshot, each counts it in its own window. The first claim by a new
repository runs retention even if the store is reusable. Eviction releases that
repository’s claim and the last claim releases the files. A private
store for another local ID prefix shares its snapshot's slot and leaves
with that snapshot or when its last checkout is removed.

Eviction unlinks the store, snapshot, text, counts and other same-key
artifacts together. Locks and generation markers stay in place. A marker
keeps a selective result from before a forced rebuild invalid even if the
writer finishes after eviction. A current selective result can still serve
its selection. Rebuilding the complete entry requires indexing the tree
again. A store removed after resolution reads as
`store_unavailable` on the next resolution. On POSIX a connection with
the store open keeps reading it. On Windows an open store can prevent
removal, so Graph retries on a later publication.

Separately, committed-tree cache users keep the current version and the newest
previous cache in each family for rollback. They can reclaim versions older
than that after 24 hours without recorded use. Successful `graph store` and `graph context`
reads may refresh `last-used.marker` in the version directory. They do not
prune versions or modify the SQLite store.

A committed `index` can start from its last compatible published store.
Graph clones it on APFS or Linux filesystems supporting reflinks and
copies it otherwise. The copy is private. Graph verifies it against the
ordered row fingerprints and store checksum saved in one `.store-base`
manifest per repository, engine and index variant. A single SQLite
transaction on that copy updates metadata and replaces only changed
records. Readers of the preceding publication see no writes to their file.

A missing, damaged, evicted or incompatible base, a changed schema or
engine, and `--force` all select a full write. Graph also writes the full
store when spooling or when the fingerprint manifest would exceed 64 MiB.
This optimization affects publication only. It never changes how the graph
is resolved or whether the snapshot is usable without the SQLite store.

The stable SQL surface consists of `brain_symbols_v1`, `brain_relations_v1`,
`brain_files_v1`, `brain_reverse_relations_v1` and `brain_symbol_fts_v1`. These are
views over Graph's tables, including typed JSON projections of provider records.
They preserve Brain's existing inspection shapes without another database.
Consumers may create connection-local TEMP aliases and join their own runtime
observations, but must not modify Graph tables. Contract changes require a new
version; internal table changes remain Graph's responsibility.

The file view exposes content_hash as git-blob:<blob> from the indexed file record,
or an empty string when no blob is available. It never hashes the live working
tree, which may differ from the committed source.

The search-store cache format is v11. Graph rebuilds older stores. Version 11
keeps the provider's original relation order in a separate metadata value.
Complete loads preserve it. Focused lookups can skip it. The public views
and their ordering are unchanged.

Version 10 left gaps between private rowids so insertions preserve snapshot order
without renumbering every later row. The public relation IDs remain dense. In
`brain_relations_v1`, filters on `from_id` and `to_id` still use the endpoint
indexes. The `id` column now computes the logical rank from the rowid and a
lookup in a table of offsets. A query by `id` alone scans the relations,
and `ORDER BY id` can require a temporary sort. For targeted lookups,
filter by endpoint before inspecting IDs.

Version 9 added Unicode NFD normalization before case folding for
`name_fold` and `qname_fold`, so focused lookups match canonically
equivalent spellings. Version 8 added JS lexical block bounds.
Version 7 removed a redundant flow table. Version 6 added the internal `declaration_line` column so type cards can start at the
declaration even when a symbol's source span includes Python decorators or
C++ template heads. Version 4 added the views. Version 5 added the indexed
symbol columns `name_fold`, `qname_fold` and `container_id` and the
`relation_type_counts` meta key for focused `--head` lookups.
The optional internal `byte_order_marked_files` meta key lists the files whose
bytes start with a UTF-16 or UTF-32 byte-order mark, so a warm query need not
scan for them. A store without it is still read; the query then scans.
The optional internal `generated_files` meta key lists the IDs of files whose
opening comments carry a code generator's notice, for search ranking.
This does not change provider schema 1.x or symbol identity. Release this contract
before the Brain consumer that retires its duplicate code graph.

## Store key

A store is a sidecar of one search snapshot entry. The snapshot key is
`searchSnapshotKeyForSchema` (`internal/sem/search_cache.go`) and hashes exactly:

- the search cache version and the provider schema version;
- the repository key class (`gh/<owner>/<name>`, or one term for every `local/` key)
  and the checkout scope (Git's `--show-prefix`);
- the **provider version**;
- the **tree** (`HEAD^{tree}` of the committed HEAD; the commit is not in the key);
- the profile, max parse bytes, the resolved file cap and any only-files list;
- the built-in secret rules digest;
- the **ignore policy**: each `--ignore-file` and `--include-file` path with its
  content, and the repository-root `.graphignore` content or its absence.

Local checkouts with different `local/<name>` keys can share a snapshot.
`graph context` translates the stored IDs into the requesting checkout's
namespace, including for ancestor results. Direct SQLite consumers need
matching IDs on disk. Run `graph index --head` in each checkout to publish
a separate SQLite file for each additional namespace. These files share
the snapshot's entry digest and follow the same retention rules. Until a
matching file exists, `graph store` reports `store_unavailable:true`.
The descriptor's `header.repo_root` always names the requesting checkout.

A trigger that wants to know when a new store is needed (Brain's watch step) can
therefore watch three inputs: the HEAD tree, the provider version from
`entire graph version --json`, and a hash of the ignore files it passes
(`--ignore-file`) plus `.graphignore`. The other terms are fixed per caller.

## File-level test suggestions

For Jest and Vitest, `graph context` can return a `tests` entry with
`kind: "file"` for a `TESTS` edge. Both inline and named test callbacks use
the spec file's ID and path. The line range identifies the call that exercised
the symbol, which can be inside a named function declared elsewhere in the
same file. Direct store readers can match these sources against the file
records.

## Ancestor fallback for `graph context`

Feature-detect it first: `entire graph capabilities --json` reports
`"context_allow_ancestor": true` in `optional_local_only_features`. The key is a
flat boolean; a provider without it does not support the flag.

`graph context --allow-ancestor N` (N from 1 to 5, default 0 = off) serves an
exact miss from an ancestor commit's store instead of returning
`store_unavailable`. Without the flag, and whenever the exact store exists, the
output is unchanged. `graph store` never serves an ancestor, and its descriptor
refuses (exits non-zero) a store whose recorded tree differs from the tree it was
keyed by.

On an exact miss Graph walks the first-parent history of the committed HEAD and
takes the newest of the N nearest ancestors that has a store under the request's
key with only the tree replaced. An ancestor built by another provider version, or
under another ignore policy, is therefore never eligible. That ancestor serves
only when:

- the paths that differ between its tree and the requested tree are listed
  completely (`git diff-tree -r --no-renames` between the two trees, in the store's
  scope coordinates, with lazy fetching disabled), and
- they number at most 5% of the files the ancestor's store indexed.

Otherwise, including a failed diff, a missing tree object in a partial clone, a
path that is not valid UTF-8 or an unreadable store, the response is the exact
miss byte for byte: `store_unavailable: true` and the same `detail`, with no
`stale` block.

An ancestor answer withholds every symbol and test whose file changed, and every
relation of a returned symbol whose other endpoint is a symbol or file node in a
changed file. It carries this block:

```json
"stale": {
  "ancestor_commit": "<first-parent ancestor whose store answered>",
  "ancestor_tree": "<its tree>",
  "commits_behind": 1,
  "changed_files": ["path/renamed_from.go", "path/renamed_to.go", "path/deleted.go"],
  "excluded_records": 4
}
```

| Field | Meaning |
|---|---|
| `ancestor_commit`, `ancestor_tree` | The ancestor whose store answered. Top-level `commit` and `tree` keep their meaning: what the served store records. |
| `commits_behind` | First-parent distance from the requested commit, 1 to 5. |
| `changed_files` | Every path changed between `ancestor_tree` and the requested tree, sorted, never truncated. A rename appears as both of its paths; a deletion as its old path; an added path the ancestor never indexed appears too. File paths only (gitlinks included), relative to the store's scope. Empty only when nothing in scope changed. |
| `excluded_records` | Records withheld from this answer: task-matched symbols and tests in changed files, plus relations of the returned symbols that touch a changed file. |

The block's absence means the answer is exact. Records outside `changed_files` are
as of `ancestor_tree`: a relation from an unchanged file can still resolve
differently in a fresh build when a changed file added or removed its target, so an
absent result is not proof of absence in the requested tree.
