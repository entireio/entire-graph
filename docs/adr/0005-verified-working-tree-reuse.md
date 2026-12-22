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
limits. A changed tree gets a fresh build with working-tree provenance.
For `def`, `neighbors`, `impact` and `explain`, `worktree_snapshot` describes
the source of the records and annotations. It is true for a fresh worktree
read. A verified committed answer omits it, even on a cold build. Only the
fresh reader emits `W_WORKTREE_SNAPSHOT`.
Bulk working-tree streams, session replay restrictions, explicit cache
disablement and the Go default with opt-in Rust are unchanged.

Each verification costs at least a scan of the listed bytes. The existing
target for unchanged `def`, `impact` and `neighbors` on this repository is
under 0.8 seconds. Timing validation and optimizing very large checkouts are
separate work.
