# AGENTS.md — operating guide for coding agents

Hand this to any coding agent working in a repo where the `entire graph` plugin
is installed. It moves initial code-location work from broad grep/read
exploration to targeted graph queries. Token impact depends on the task and the
model, so treat any single figure as scenario-dependent; the measured range and
the conditions behind it are in the [README](README.md).

Two guidance surfaces coexist here on purpose. `.entire/agent-guide.md` is the
generated activation artifact — regenerated in full by `setup`, so never
edit it by hand — and is what agents load through the managed block at the end
of this file. This document is the maintained long-form reference; its examples
pass flags explicitly (such as `--format text`) for readability rather than
relying on command defaults.

## What this gives you

A precomputed code graph is available through the `entire graph` command — functions, classes, methods, types, routes, and the calls/inheritance/field/service relations between them, parsed with tree-sitter. Built-in analysis is local and no-egress (no network, no model, no keys). Use it for every code-location or relationship question, including when you already know the file. The same repository view and options yield the same graph, but static relations can be heuristic or incomplete; inspect focused source and verify the resulting change. Some commands write derivative caches or explicitly requested setup/report files; inspect command help when filesystem writes matter.

Default flags to remember: pass `--repo .` when you're not inside an Entire session. The interactive query family (`query`, `def`, `explain`, `neighbors`, and `impact`) reads your **working tree by default** so uncommitted edits are visible; `--head` switches those commands to committed-tree semantics, and names each answered file that differs in the working tree (`W_HEAD_WORKTREE_DIFFERS`). Other command families have different defaults.

---

## The parts of the graph

Reach for the smallest tool that answers your question.

### 🔍 query — *find the code for a task*
Ranked source regions for a plain-language description, with the source and `file:line` inline. Hybrid ranking over bodies, identifiers (camelCase/snake_case aware), signatures, paths, and graph neighbors. Output is byte-budgeted to drop straight into context.

```sh
entire graph query --repo . --query "<the task or bug in one plain sentence>" --format text --top-k 8
```

- `--format agent` for compact ranked output with latency telemetry; `json`/`ndjson` for the full schema (completeness, partial failures, diagnostics).
- `--top-k N` result count; `--max-context-bytes N` byte budget (`0` = unbounded).
- Working-tree queries can reuse a committed snapshot after verifying raw inputs. Add `--head` to read the committed tree directly.
- `--profile syntax-only|fast|full` (default `fast`); `--index-all-files` or `--max-indexed-files N` to widen/bound cold-search parsing.

**When:** every task that requires finding code, including when a task or Brain brief supplies locations.

### 🕸️ neighbors — *who calls this / what does it call* (targeted relations)
Direct incoming/outgoing relations for **one** symbol, with definition locations, plus bounded two-hop paths at `--depth 2`. For the full blast radius of a change, prefer `impact`; use `neighbors` when you want one specific relation/direction. Never `edges` for this (full stream).

```sh
entire graph neighbors --repo . --symbol NAME --relation CALLS --direction in   # who calls NAME
entire graph neighbors --repo . --symbol NAME --relation CALLS --direction out  # what NAME calls
```

- `--file path` — **required** when the symbol name is ambiguous (multiple defs); the graph returns definitions only until you disambiguate.
- `--relation CALLS` (default is the call family) — pick another relation to follow it instead, or several as `--relation CALLS,IMPORTS` (any case). An unknown type is an error listing the valid ones, never an empty answer.
- `--direction both|in|out`, `--depth 1|2`, `--limit N`.
- `--internal-only` drops unresolved external endpoints; `--exclude-tests` drops test-only neighbors.
- `--format agent|text|json`; `--head` for cached committed-tree; `--profile fast` for shallow call resolution (default `full` favors correctness).

**When:** "what breaks if I change X", "who uses this", tracing a call chain — after query has given you a concrete symbol name.

### 💥 impact — *one-shot blast radius for a change*
Everything the graph knows about changing **one** symbol, in a single bounded explanation: direct + transitive callers (two hops by default), callees, type consumers (`USES_TYPE`/`PARAM_TYPE`/`RETURNS_TYPE`, including the types that hold the focus in a field), readers of a constant (`READS_FIELD`), data flows, files that historically change together with the symbol's file, same-container siblings, and the files that import it (for example the importers of a manifest's `dependency` record). Text output is sectioned, `file:line` per entry, capped per section and ~4 KB total.

```sh
entire graph impact --repo . --symbol NAME [--file path] [--depth N|all] [--format text|json]
```

- Ambiguous names return the definition list and exit 3 — rerun with `--file`, `--line` or `--kind` to pick one.
- `--depth` N|all (default: 2). Above two hops or with `all`, inspect dependency paths and covering tests. Budget stops mean counts are lower bounds.
- `--limit N` per-section entry cap; `--max-context-bytes N` total text budget; `--exclude-tests`; `--head` / `--profile` as in `neighbors`.

**When:** before changing behavior of a specific function/type — "you're changing ordering: here is every place results are ordered, limited, or consumed downstream" — one command instead of chaining neighbors + edges + git log.

### 🧭 file / path / entry-points / unused — *whole-graph lookups*
Four direct answers that would otherwise take a chain of `neighbors` calls. All read the working tree by default (`--head` for the committed tree) and take `--format text|json`.

```sh
entire graph file --repo . internal/cli/root.go          # what it defines and imports, who imports it
entire graph path --repo . --from A --to B               # shortest recorded call chain (reverse shown if only B reaches A)
entire graph entry-points --repo . [--kind route,main,job,tool]
entire graph unused --repo . [--in DIR] [--status all]   # definitions nothing uses; check each before deleting
```

`entire graph neighbors --symbol A --symbol B` answers several symbols in one call, as does `entire graph impact --symbol A --symbol B`, and JSON answers from `def`, `neighbors`, `impact` and these lookups carry `next_steps`.

### 📇 symbols — *definitions*
Full stream of symbol records (stable `compound-v1` ID, kind, qualified name, source range, signature, language, container). This is a **bulk NDJSON stream of the whole repo**, filtered to the symbol record type — there is **no positional name argument** and no server-side name filter; grep the stream client-side, or prefer `query`/`neighbors` for a targeted single-symbol lookup.

```sh
entire graph symbols --repo . --format ndjson [--worktree]
```

**When:** you need the complete definition inventory (e.g. ingesting into a store), not a single lookup.

### 🔗 edges — *relations*
Full stream of relation records across all 30 types (`CALLS`, `IMPORTS`, `EXTENDS`, `HANDLES_ROUTE`, …), each tagged with resolution and confidence. The stream is whole-repo by default; `--to`, `--from`, and `--relation` filter it server-side. For one symbol's callers/callees, prefer `neighbors` because it annotates resolved definitions and call sites from source.

```sh
entire graph edges --repo . --format ndjson [--worktree] [--to ID|NAME] [--from ID|NAME] [--relation TYPE[,TYPE...]]
entire graph edges --repo . --relation CALLS --confidence-below 0.8 [--resolution name_only] [--provenance AMBIGUOUS]
```

`--min-confidence`, `--confidence-below`, `--resolution` and `--provenance` filter by how certain each relation is; every filter given must hold.

**When:** you want every relation (bulk export / ingestion) or a filtered relation stream. For a targeted one-symbol question, use `neighbors`.

### store — read-only code store for local integrations

`entire graph store --repo . --profile full` resolves the committed-tree SQLite
store as a JSON descriptor without building it. Consumers open read-only and
verify the entry digest; see [the store contract](docs/store-contract.md).
`--ignore-file` and `--include-file` are repeatable and must match the indexed
policy. `--cache-dir` selects its cache root. Missing stores report
`store_unavailable=true`; build with `entire graph index --head`. The store is
written by default. `ENTIRE_GRAPH_SEARCH_STORE=0` disables automatic reads and
writes. Explicit `store` and `context` requests can still read an existing store.
If `index`, a lookup or a query cannot write the store, the command still
succeeds with a `W_SEARCH_STORE_UNAVAILABLE` warning. Lookups then load
the full snapshot.

### context — bounded task context from the code store

`entire graph context --repo . --task "<task text>"` returns ranked symbols,
relations and test suggestions as JSON without parsing or building. It also
accepts repeatable `--ignore-file` and `--include-file` policy files, plus
`--profile` and `--cache-dir`, matching the index that built the store.
`--allow-ancestor N` (at most 5, opt-in) answers an exact miss from a recent
first-parent ancestor's store, withholds everything in files changed since, and
marks the response with a typed `stale` block; see
[the store contract](docs/store-contract.md#ancestor-fallback-for-graph-context).

### 🗺️ snapshot — *the whole graph*
One header record, then file, external-endpoint, symbol, and relation records, streamed so memory stays bounded. Superset of `symbols` + `edges` + files.

```sh
entire graph snapshot --repo . --format ndjson [--worktree]
entire graph snapshot --repo . --format scip > index.scip 2> index.scip.omissions.json
```

The experimental `scip` format is a complete-snapshot binary projection for
standard SCIP consumers. Native NDJSON remains the lossless default; SCIP
retains one complete index in memory and reserves stderr for its JSON omission
note, so it cannot be combined with `--progress`. Its SCIP package version is the
project's own declared version from the root manifest (`0` when none declares
one), never the commit, so a symbol keeps one identity across commits; worktree
provenance is marked in the note rather than in the version.

**When:** ingesting the full graph into agent memory or a store such as Entire Brain, or exporting a navigation-oriented index to a SCIP consumer.

### 🧬 diff / analyze / commit / checkpoint — *what changed + risk*
Entity-level change list (added / removed / renamed / signature-changed / body-changed / decoration-changed) with a heuristic **dependent count**, so a signature change with many dependents stands out. `entire graph relation-diff --base A --head B` is the relation-level counterpart: relations added, removed or changed between two revisions, by default HEAD and the working tree.

```sh
entire graph relation-diff --repo .                 # what uncommitted edits did to the relations
entire graph commit HEAD --json                     # a commit vs its first parent
entire graph diff --base main --head HEAD --json    # between two refs (analyze is an alias)
entire graph checkpoint <id> --json                 # the commit behind an Entire-Checkpoint trailer
```

**When:** judging whether a change is safe to keep / revert / continue, or reviewing a branch/PR. High dependent counts on a signature change = run tests first.

### 🏗️ index — *build / warm one cache variant*
Prebuilds a durable, complete committed-tree snapshot and verifies it was
written before latency-sensitive work. Reuse is cache-variant-specific: a
later `--head` query finds the entry only when caching is enabled and it
resolves the same cache directory, profile, ordered ignore/include paths and
contents, and `.graphignore`.

```sh
entire graph index --repo . --head --profile full --cache-dir /path/to/cache --format json
```

**When:** once, up front, on a large repo before a batch of `--head`
searches/neighbors queries that use the same cache variant. `index` defaults to
`--profile full` while `query` defaults to `fast`. The installed guide uses
`query --profile full --head`, which can reuse that index in the same cache directory.
Match the whole variant: unchanged keyed inputs and tree produce a hit, while
a changed tree or changed input selects or builds another entry.

### 🧭 capabilities / version — *feature-detect*
```sh
entire graph capabilities --json    # semantic vs inventory-only languages, relation types, features
entire graph version [--json]       # provider name + plugin version
```

**When:** before assuming a language is semantically parsed, or to confirm which build is installed.

### 📊 stats — *did the graph actually save anything?* (for humans, not for you)
```sh
entire graph stats --repo . [--since 30d|7d|all] [--format text|json] [--sessions-dir path|--transcript path]
```

Local report over Claude Code transcripts in `~/.claude/projects/<path-slug>/`,
Codex rollouts for this checkout under `$CODEX_HOME/sessions/` (default
`~/.codex/sessions/`) and Cursor JSONL in
`~/.cursor/projects/<path-slug>/agent-transcripts/`. `--sessions-dir`
overrides discovery. Use `--verbose` for counts by host or `by_host` in JSON.
The report includes graph
calls per verb vs. exploration calls (`Read` whole-file / `Read` line-range / `Grep` / `Glob` /
shell `grep|find|cat|head|tail|sed|awk`), observed result bytes, session tokens reported by transcript
`usage`, and **observed follow-up** rates with a signed modeled balance, explicitly not measured savings.

A shell call counts as exploration only when the LEADING stage of one of its pipelines runs a
locate tool: `grep -rn foo . | head` does, `go test ./... 2>&1 | tail -40` does not, and a write
(`cat > file`, a here-document, `tee`, `sed -i`) never does. `entire sem edges|symbols` counts as a
graph call, like `entire graph <verb>`.

The headline reports **observed follow-up**, an observational proxy: each observed
`query`/`search`/`neighbors`/`impact` result is classified by the next 5 tool calls issued AFTER
its delivery, in the same transcript — error, ineligible (empty or no file named), re-query
(graph lookup, `Grep`, `Glob`, shell search), follow-up read of a named file (overlapping lines /
different region / unknown span / shared), censored (transcript ended first), or no follow-up. Every class
is counted in one reconcilable denominator (`graph_locate_*`, `*_rate`). The signed
`modeled_balance_*` credits only no-follow-up results, and only under the stated assumption that
each replaced one average exploration result; absence of a follow-up is not an observed avoided
call. Path overlap is a suffix match on extension-bearing paths named by result rows;
coverage diagnostics, VERIFY and source-body mentions name no located file. One read is
span-attributed to one result and counted as shared for other results naming that file.

Codex batches count recognizable commands separately. Polls and waits do not
consume follow-up slots. Incomplete and ambiguous output stays outside the model.
Codex subagents have separate session IDs. See [report limits](docs/operations.md#command-and-output-attribution).

The legacy 1:1 model (`--verbose`, `estimated_savings_*`) assumes each observed locate result replaces ONE
exploration result, priced using that session's average exploration bytes/result, then subtracts
graph result bytes. The 1:1 substitution is unvalidated; bytes/4 is only a rough token estimate.
Queries, output truncation and task quality are not controlled, so this does not establish causal
savings. `estimated_savings_est_tokens_unfloored` keeps negative sessions, and
`sessions_with_savings_comparison` distinguishes an available zero from no comparison. The status
line reads `modeled_balance_est_tokens` (net, signed) and `gross_covered_est_tokens` (gross).
Legacy positive-only savings, percentage and graph-first JSON fields remain for compatibility;
they are not human-facing evidence of savings or behavior. No network; local parse-cache writes
can be disabled with `--no-cache`.
`--transcript <path>` narrows
the whole report to one session (including `<session>/subagents/*.jsonl` for Claude Code), which is
the scope `entire graph statusline` renders as a live Claude Code status line, in tokens only,
after the indexed graph's size (`N nodes | M edges`, shown only when HEAD itself is indexed).
The status line is opt-in: `entire graph setup` asks at a terminal (default no) before installing
it in `.claude/settings.local.json`, and never when another settings scope already defines one;
`entire graph setup --statusline` installs it without asking, overriding a shared or user line,
and `entire graph setup --no-statusline` skips it.

**When:** a human asks what the graph is buying them. Agents should not run it as part of a coding task.

---

## Repository-specific workflow

Follow `.entire/agent-guide.md`, generated from repository state. For tasks that
require finding code, combined mode starts with `entire brain brief "<task>" --json`.
Both combined and Graph-only modes require
`entire graph query --repo . --profile full --head --format agent --max-context-bytes 4096 --query "<task>"`
even for small edits, follow-ups, or known locations. Each later locate or
relationship question also goes through Graph (`def`, `neighbors`, `impact`,
all with `--head`). Drop `--head` when the answer depends on uncommitted changes.
Reserve grep for literal text.
Use Graph for discovery, structural analysis, and semantic revision comparisons, and
Brain for retained knowledge, prior decisions, and checkpoint/session history.

Current source and executed tests establish present behavior; historical answers
explain prior intent. Investigate disagreements. Exit status 2 or 3 from `query`,
`def`, `neighbors` or `impact` is an answer, not a failure: the answer is on stdout.
On 2 nothing matched exactly, so pick one of the printed candidates or rephrase; on 3
a name has several definitions, so rerun with `--file`, `--line` or `--kind`. Only
another non-zero status is a failed query. A failed query is reported and falls
back to direct source inspection for that query only — it does not retire the tool for
the session — and does not authorize automatic installation, configuration, or repair.
See [the contract](docs/agent-coordination.md) and the
[exit-status table](docs/commands.md#exit-status).

## Operating doctrine

1. **Follow the generated workflow.** Start every code-location task with the required lookup sequence and use Graph for each follow-up code question.
2. **Treat results as evidence, not truth.** Read focused source around the result and widen the check when behavior, aliases, generated code, or dynamic dispatch could matter.
3. **Use graph follow-ups when they answer a real question.** `impact`, `callers`, and `neighbors` are appropriate for blast radius and related-site checks; avoid exploratory whole-graph dumps.
4. **Make the smallest complete change.** Check sibling sites and contracts when the task implies them.
5. **Verify before stopping.** After edits, inspect the suggested `VERIFY:` command and run relevant named regressions or the nearest focused check. A lookup alone does not trigger tests. A `narrow` tier can select an entire package. Check the scope, expected cases and runtime before starting. Reserve package and suite runs for required gates, explicit requests or changes that need that breadth. Confirm the cases ran, keep complete logs and report failures, skips and unverified coverage. Do not repeat an unchanged successful check solely to recover output.
6. **Optimize context after correctness.** Prefer precise queries and line ranges, but never trade resolution for fewer turns.
7. **Account for semantic coverage.** Inventory-only files have file records but no semantic relations; verify incomplete results against current source.

Quick mental model:

```text
locate  →  entire graph query --query "..."          (ranked code + file:line)
impact  →  entire graph impact --symbol X              (one-shot blast radius: callers, types, data flow, co-change)
callers →  entire graph neighbors --symbol X ...       (targeted callers/callees of X)
change  →  entire graph diff --base A --head B          (entity-level, with dependents)
ingest  →  entire graph snapshot --format ndjson        (whole graph)
report  →  entire graph stats --repo .                  (human-facing: graph vs grep/read usage + estimated token savings)
```

---

## Working on entire-graph itself

If your task is modifying this repository (not just using it), the build/test surface is in `mise.toml`:

```sh
mise run test:focus -- ./internal/sem TestRev2FinderLanguages   # one package and exact names
mise run test:focus -- ./internal/corpus cases/swift corpus/case-0277
mise run build   # Go CLI and Rust companion (needs CGO, C/C++, Cargo and Python)
mise run test    # Go suite against the native companion
mise run compare:merge-base   # corpus records of the working tree vs its merge base with origin/main
```

The `check` task runs formatting, vet, builds, Rust tests and lints, script
tests and the local Go tier. That tier covers language behavior, goldens,
the engine boundary, the CLI command surface, corpus replay and small
packages. The `check:full` task replaces the local selection with the full
Go suite (`test`) and CI's two additional steps, the equivalence race guard
(`test:race:guard`) and the cache encoder without jsonv2 (`test:nojsonv2`).
The whole race suite (`test:race`) stays opt-in outside both gates.

For changes in the CI tier, select the affected area with `mise run` and
one of `test:search` (including exact-name sweeps), `test:repo` (repository
access and Git), `test:cache` (including records and stores), `test:diff-risk`
(diff, risk and comparison tooling) or `test:robustness` (resource limits,
failure handling and the benchmark command). Use named tests for a narrower
check. CI continues to run both tiers.

When adding, renaming or removing a Go test file, update the path in
[`scripts/go-test-tiers.txt`](scripts/go-test-tiers.txt). Every test file
gets one row, including platform-specific files and test helpers. Run
`mise run test:tiers` to check the assignments without running either tier.

For local iteration, pass one package and one or more literal Go test names to
`test:focus`. It compiles once, checks the roots, shows available historical CI
timings and reports the complete local log path. Use `--plan` before the package
to preview without executing cases. Slash-separated subtests are checked at
runtime. The corpus also accepts fixture paths without the `.fixture` suffix.
Empty matches, missing cases and explicitly selected skips fail. After a
timeout, keep the log and rerun just the unfinished or failed cases. A partial
run cannot satisfy the full gate. Check docs-only work against the affected
documents.

Before pushing a parser or resolver change, run `mise run compare:merge-base`.
It builds the merge base with `origin/main` and the working tree, replays the
fixture corpus through both in every profile, and fails on a symbol or
relation the merge base records and the working tree drops. CI runs the same
check as `merge-base compare` on pull requests ready for review. Record each
intended removal and its reason in a new file under
`tools/mergebasecompare/intended-removals/` in the same change.
See `tools/mergebasecompare/README.md`.

Select by behavior. Go tests cover CLI output, caching, Git and the maintained
Rust engine as well as explicit Go rollback. For a language change, include
the affected fixtures and a control from another language. Review golden
changes and rerun without `-update`. For a new expensive test, document the
regression it catches and why a smaller fixture or lower-level assertion would
miss it. Keep subprocess checks for crashes and real Git checks for repository
behavior. See the [engine guide](docs/rust-engine.md#build-and-verify).

For direct Go test commands on Unix, first run `mise run build:rust` and
`export ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph"`. On Windows,
use the absolute path with the `.exe` suffix.

Contract rules that must not break: schema `1.x` is frozen and additive-only (`docs/adr/0001-ga-schema-contract.md`); the provider is **no-egress** (never add remote fetches, hosted API calls, telemetry, or runtime grammar downloads); `compound-v1` symbol IDs must stay stable across ordinary edits, and any parser change that RE-KEYS existing symbols, or otherwise changes what the engine emits for a language, must bump an identity revision in the same commit (see *Which identity revision to bump* below) — the record and search caches are keyed on the git tree of the source, which a parser edit does not change, so without the bump upgraded users keep being served the old symbols from a stale cache and the fix is invisible; unsupported/unparseable files must surface as machine-readable partial failures, never silent drops. The maintained parser and relation engine lives in `rust/graph-core`. The Go engine is frozen for explicit rollback. Go host logic lives under `internal/` (`sem` = graph/search, `cli` = hand-rolled dispatch, `gitutil` = git subprocess); `cmd/entire-graph/main.go` is a thin entry point. The plugin manifest (`entire-plugin.yml`) registers the subcommand `graph`, so users type `entire graph ...`. This project was **previously named `entire-sem`** — do not reintroduce the old name. **Entire Brain** (`entire-brain`) is the separate downstream consumer of this provider's NDJSON — not an old name for this project.

### Which identity revision to bump

Each language has its own identity revision, one small file per language
under `internal/identity/revisions/languages/`, and
`internal/identity/revisions/core` holds the core revision. The Go host embeds
these files and the Rust engine reads them when it is built; never copy a
value into code. A bump is one edit to one file, raising its counter by one:

- A change in one language's extractor bumps that language's revision.
- A change in shared reading or resolution code bumps core: identifier
  reading, encodings, language routing, inventory-only records, resolution
  used by several languages, the symbol id scheme. A language without a file
  of its own is covered by core.
- When in doubt, bump every affected language.

Two branches that bump the same language edit the same line of the same file,
so they conflict on merge; resolve it by raising the counter past both.

A file whose extraction runs another language's extractor (a component's
script block read as TypeScript, a Razor view's code read as C#) is keyed by
that language's revision too, through `keyEmbeddedLanguages` in
`internal/sem/identity_keys.go`. A change that makes one language's files go
through another extractor adds the pair there in the same commit.

A language that gains a semantic extractor gets its own file (named by
`identity.Slug`, starting at `revision: 1`). `identity_revision` itself is
derived from all these values; never edit it. A language bump discards the
cached extractions of that language and the whole-repository caches of trees
that hold it; a core bump discards every cache. Record why in the commit and
the changelog fragment; `internal/identity/history.md` keeps the notes from
before the split.

The rule that makes this hold between releases: **a released engine's output
for a language may change only together with that language's revision or the
core revision; development builds are isolated by their binary.** A release
keys its caches on the engine's name (`rust` or `go`), not on the companion's
bytes, so a Rust change that alters any language's output without a bump
would be served stale caches by users who upgrade. That cost is accepted:
with the binary in release keys, every release would discard every cache and
a bump of one language could not keep the others' caches. So every change
that alters what the engine emits for a language bumps a revision, whether
or not it re-keys symbols. Once a pull request is ready for review, the
merge-base comparison lists each corpus record a change adds, removes or
alters, which is where a missing bump shows. A development build (version
`dev`, `v0.0.0-ci`, or a `git describe` result away from a tag), a nightly, and any
`ENTIRE_GRAPH_RUST_BINARY` companion also key on the binary's SHA-256, so
only releases depend on the rule. The rule is stated in code at
`writeCacheEngine` in `internal/sem/cache_key.go`; `mise run
test:release-scoping` proves it with real release builds.

For C++ member functions declared without a body, the ID includes a hash of
the emitted `signature` even for a lone declaration. Inserting or reordering
distinct overloads preserves existing IDs. Changing the emitted `signature`
changes that declaration’s ID.

### Changelog entries

Do not edit `CHANGELOG.md`. A user-visible change adds one file,
`changelog.d/<section>/<name>.md`, where `<section>` is `removed`, `added`,
`changed`, `deprecated`, `fixed`, `security` or `documentation` and `<name>`
starts with the trail or pull request number. The file holds the entry text
without the leading `- `, wrapped as it should appear. `python3
scripts/changelog.py check` validates it. A change users cannot see instead
puts a line `Changelog: none` in the pull request description. The
`changelog` check enforces both; `mise run changelog:release <version>`
assembles the fragments at a release. Details are in
[`changelog.d/README.md`](changelog.d/README.md).

### Analyze every PR locally with Graph

**Run and analyze a local Graph semantic diff for every PR review**, even
when hosted Semantic Diff succeeds. Fetch the current target and PR commits.
Compare their merge base with the exact PR head. Repeat after either ref moves.

For open, same-repository PRs, use a trusted copy of the helper with Python 3,
authenticated `gh` and the Graph plugin. Set `PR` to the GitHub PR number.

- Review the published head with `python3 scripts/graph-evidence.py "$PR"`.
- Before pushing, commit first and run
  `python3 scripts/graph-evidence.py "$PR" --before-push`. Confirm the
  reported head is the commit you intend to push. Verify the published head
  again after the push.

For other PRs, run `entire graph diff --repo . --base "$MERGE_BASE" --head "$HEAD_SHA" --json`
with the resolved commit IDs. Use trusted tooling throughout. If the installed
plugin lags the repository's parser, repeat the comparison with a local build
from trusted `main`. Never build an untrusted PR to obtain the reviewer.

Check the reported revisions. Inspect changed entities, signatures, moves,
renames, dependent counts and their evidence. Trace consequential changes
with Graph and verify them against source and tests. Compare the file list
with Git, inspect warnings, and review unsupported or missing files directly.
Summarize the semantic impact and any failures or coverage gaps for the user.
Zero parsed entities alone cannot establish that nothing changed.

Keep the Graph report local. **Never put Graph evidence in a trail description,
even temporarily.** Do not post it as a comment or finding to feed an agent.
Hosted Semantic Diff runs independently as one of eight ready-only project
agents. Check its rationale for the current commit and distinguish Git-only
results from local Graph analysis. Do not enable file runners.

### Working in a scratch worktree: adopt the session first

Entire binds an agent session to the worktree it started in, and links a commit to
that session through a `Entire-Checkpoint:` trailer added by its git hooks. Commits
made in a DIFFERENT worktree are not linked: no checkpoint, no trailer, and the
work is absent from `entire checkpoint list` even though the hooks are healthy and
`entire doctor` reports nothing wrong.

That is easy to hit precisely because reviewing a pull request should happen in a
scratch worktree rather than the primary one. Before the first commit in it, run
from inside the scratch worktree:

```sh
entire session adopt <session-id> --from /path/to/primary/worktree
```

`entire session current` shows the id, and `entire session info <id>` shows which
worktree a session is bound to and how many checkpoints it has. A session that has
made commits but reports `Checkpoints: 0` is the symptom.

If it is already too late, `entire session attach <session-id>` builds a checkpoint
from the transcript and links it to the last commit. Two cautions:

- It attaches to the last commit **of the current branch**, so make sure that
  branch is up to date first. A primary worktree that has only ever fetched still
  points at whatever it was on when the session started.
- Do not pass `--force` on a branch whose tip is already pushed: that flag amends
  the last commit to add the trailer, which rewrites published history. Without it
  the checkpoint is still created and the trailer is printed to paste into a later
  commit instead.

<!-- entire-agent:begin -->
Read .entire/agent-guide.md for this repository's workflow, source inspection, and verification guidance.
@.entire/agent-guide.md
<!-- entire-agent:end -->
