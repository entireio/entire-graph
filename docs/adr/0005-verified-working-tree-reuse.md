# ADR 0005 — Verify working-tree inputs before reusing committed snapshots

Status: Accepted
Date: 2026-12-22

This supersedes the mandatory rebuild in [ADR 0004](0004-working-tree-cache-security-boundary.md).
Its security boundary and [ADR 0002](0002-committed-tree-cache-key.md)'s
committed-tree cache identity still apply.

## Context

Repeated interactive queries can spend most of their time rebuilding an
unchanged graph. Git's idea of a clean checkout is insufficient. Index
metadata can miss edits that preserve size and timestamps. Conversion filters
can conceal byte differences and run programs selected by a repository.

## Decision

The Go host verifies a working-tree request before either engine can use the
committed search path. Verification is local and lasts for one request.

1. Pin the HEAD commit and tree after checking Git metadata. Capture the
   explicit ignore/include files and optional `.graphignore` for the usual
   committed cache key.
2. Enumerate the pinned tree with bounded, NUL-delimited `git ls-tree`.
   Compare the provider's regular-file inventory, including its exclusions,
   with the bounded working-tree discovery used for a fresh snapshot.
   Untracked files, explicit includes, vendor rules, symlinks and checkout
   excludes follow that discovery policy. Compare the whole inventory before
   selecting query candidates.
3. Open regular files under a pinned repository root. Hash each raw file
   with its Git blob header and the repository's object format. Require the
   exact size and object ID. Check resolver inputs beyond the listing,
   including absent root and nested module manifests and TypeScript config
   inheritance. Inspect relative JS, TS and Vue import candidates and
   re-exports. If a candidate exists outside the verified listing, rebuild
   without opening that excluded file during verification. Recheck absent
   candidates. Repeat discovery and check for observed changes to files,
   policy, checkout identity and HEAD. Any uncertainty takes the existing
   fresh working-tree path.
4. A match selects the committed reader with the captured policy, engine,
   profile and limits. Require the returned commit and tree to match the
   verified revision. A cold build reads committed objects. Working-tree
   bytes never populate a persistent entry, even if the checkout changes
   and changes back between checks.

Verification uses no Git status, conversion filters, daemon, watcher or
remembered cleanliness verdict. File metadata can veto reuse but cannot
authorize it. Concurrent filesystem edits cannot be observed atomically.
A result describes the inputs seen during verification. Subsequent requests
check them again.

## Consequences

Verified queries can share the committed compressed snapshot and SQLite
store. Cache misses remain possible on clean checkouts, including truncated
listings, incomplete reads, unsupported file shapes and verification budget
limits. A changed tree keeps working-tree provenance. The body-edit extension
below describes when it can reuse file-level parse results.
For `def`, `neighbors`, `impact` and `explain`, `worktree_snapshot` describes
the source of the records and annotations. It is true for a fresh worktree
read and for a body-edit overlay. A verified committed answer omits it,
even on a cold build. Both working-tree paths emit `W_WORKTREE_SNAPSHOT`.
Bulk working-tree streams, session replay restrictions, explicit cache
disablement and the Go default with opt-in Rust are unchanged.

Each verification costs at least a scan of the listed bytes. The existing
target for unchanged `def`, `impact` and `neighbors` on this repository is
under 0.8 seconds. Timing validation and optimizing very large checkouts are
separate work.

## Extension for body-only edits

The Go host treats a raw source mismatch as a candidate for a one-request
overlay. It loads only a complete matching committed entry with private parser
metadata, including byte ranges, parameter types and C++ ownership. It checks
the new bytes against the comparison, pins the remaining reads to committed
objects, and rechecks the inputs before accepting the result. Older entries
can still serve clean hits. Rebuild the committed index to add the metadata.

Each file owns its symbol records and parser diagnostics. Changed files
replace those contributions in path order. The host compares the declaration
records, import bindings and source outside callable spans. It discards the
overlay on any interface change or uncertainty. Rust receives cached symbol
records alongside unchanged sources and must acknowledge their reuse. The
normal engine selector still chooses Go by default and Rust on request.

The dependency boundary for relations is the entire selected corpus.
Resolution can depend on other files, negative lookups and arbitrary body
text. A return flow can start in an unchanged file. Replaying the original
ordered reducers from sources recovers contributions even when the committed
evidence was truncated. It also rebuilds external endpoints, history edges,
diagnostics and the indexes used for search. This design saves entity parsing
and repeats resolution, including scope scans. The one-file query target is
under 1.5 seconds against the original 7.5-second baseline. Timing validation
remains deferred until benchmarking is requested.
