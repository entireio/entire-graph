# Entire Graph documentation

These are the current project documents, organized by what you are trying to
do. `entire graph help` lists the public command surface and documented flags;
the command parsers define what the binary accepts, including deliberately
help-hidden compatibility and tuning flags. Generated capability data is
authoritative in `entire graph capabilities --json`.

## Using Entire Graph

| Document | Purpose |
| --- | --- |
| [Root README](../README.md) | What Entire Graph is, installation, activation, and the first agent task |
| [Agent activation](agents.md) | `setup` file effects, rerun and marker behavior, client notes, verification, and recovery |
| [Command reference](commands.md) | Task-grouped manual and automation surface, with the defaults that matter |
| [Environment variables](environment.md) | Which commands and hooks read each setting, defaults and flag precedence |
| [Search results and ranking](search.md) | What `query` returns and how to read it |
| [Risk gate](risk-gate-action.md) | Fail a pull request on change impact with `risk --fail-on`/`--max-dependents`, and the GitHub Action that comments the summary |
| [Operations](operations.md) | Installation channels, cache locations and keys, prewarming, reports, and release archives |
| [Trust and security](trust-and-security.md) | What the tool reads, writes, executes, and sends over the network |
| [Language support](language-support.md) | Current semantic and inventory-only language matrix |
| [Captured session evidence](evidence/2026-08-16-mux-agent-session.md) | Point-in-time record backing the root README's transcript: capture conditions, events, and verbatim outputs |

## Integrating and contributing

| Document | Purpose |
| --- | --- |
| [Contributing](../CONTRIBUTING.md) | Build prerequisites, the checks CI runs, and what a change to dependencies or benchmark numbers additionally requires |
| [Changelog](../CHANGELOG.md) | User-visible changes per release; a tagged release publishes its section as the release notes. Unreleased entries are files under [`changelog.d/`](../changelog.d/README.md) |
| [Semantic provider requirements](semantic-provider-requirements.md) | Provider responsibilities, ownership boundary with Entire Brain, profiles, relations, warnings, and limits |
| [Store contract](store-contract.md) | Read-only SQLite access, retention, and ancestor fallback for task context |
| [Diagnostic codes](diagnostics.md) | Every warning and partial-failure code, with its effect scope and meaning |
| [Snapshot format](snapshot-format.md) | Streaming NDJSON contract, compact artifact, and schema compatibility rules |
| [Entire Brain and Entire Graph boundaries](brain-and-graph-boundaries.md) | Ownership decisions and explicit non-goals |
| [Benchmarks](benchmarks.md) | Quantitative methodology, results, corrections, and caveats; `bench/README.md` documents the harness layout and flags |
| [ADR 0001](adr/0001-ga-schema-contract.md) | Accepted `1.x` schema compatibility contract |
| [ADR 0002](adr/0002-committed-tree-cache-key.md) | Accepted committed-tree cache-key decision; authoritative for committed-tree cache identity |
| [ADR 0003](adr/0003-working-tree-search-snapshot-cache.md) | Superseded clean-tree search-snapshot reuse decision |
| [ADR 0004](adr/0004-working-tree-cache-security-boundary.md) | Working-tree cache security boundary |
| [ADR 0005](adr/0005-verified-working-tree-reuse.md) | Verified reuse of committed search snapshots |
| [RFD 0006](adr/0006-reference-positions.md) | Proposed phased rollout of measured SCIP reference positions and performance gates for agent use |

Completed plans, superseded references, branch diaries, and point-in-time proof
logs are listed in the [archive](archive/README.md). Archived documents are kept
for provenance and are not normative. Internal working drafts are not listed
here and are not normative either.

## Sources of truth

| Subject | Source |
| --- | --- |
| Public commands and documented flags | `entire graph help`, `entire graph <command> --help`, and `internal/cli/help.go` |
| Accepted arguments, including help-hidden flags | Command parsers under `internal/cli/` |
| Languages, profiles, and relation types | `entire graph capabilities --json` |
| Provider schema | [ADR 0001](adr/0001-ga-schema-contract.md), [snapshot format](snapshot-format.md), and `internal/sem/provider.go` |
| Committed-tree cache identity | [ADR 0002](adr/0002-committed-tree-cache-key.md) and the cache implementations under `internal/sem/` |
| Working-tree cache eligibility | [ADR 0005](adr/0005-verified-working-tree-reuse.md) and `internal/sem/search_worktree.go` |
| Agent activation behavior | [Agent activation](agents.md), verified against the installed release |
| Benchmark behavior | [Benchmarks](benchmarks.md), `bench/README.md`, and `cmd/graph-bench` |
