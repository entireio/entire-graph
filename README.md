![entire-graph theme](docs/images/gh-repo-cover.png "entire-graph cover image")

# Entire Graph

Agents are continually spending their budgets before they write the first line
of code, rummaging through files, grepping for function names, and re-reading
the same files and configs, as they attempt to understand a codebase fresh with
each session. According to [OpenRouter's Head of Insights](https://www.linkedin.com/posts/peterjameswalker_february-6th-2026-potentially-the-last-share-7493029881841344512-IK89/?utm_source=share&utm_medium=member_desktop&rcm=ACoAABfX0nABz6sCWbPldiV_9liETVfz5fRLAD0), agentic
token usage grew 14x between February and August 2026, up from 0.51 trillion tokens
to 7.3 trillion.

Entire Graph is a plugin for the Entire CLI specifically designed to enable your
agents to stop paying that cost. It hands your agent a precomputed map of a Git
repository: ranked code search plus definitions, callers, types, routes, and
change impact, each with `file:line` locations. The built-in analyzer parses the
repository locally with tree-sitter and makes no network requests, model calls,
or API-key lookups.

When running [LoCoMo](https://github.com/snap-research/locomo) against competitors,
we measured the top score of 94.74% for Entire Graph. We also observed token savings
up to 71% depending on the coding scenario. As always, your mileage may vary.

## Features

- Ranked code search from plain-language task descriptions, combining lexical matches across source bodies, identifiers, signatures, and paths with graph relationships.
- Agent-ready results with source snippets, file:line locations, configurable context budgets, ranking explanations, and suggested verification commands.
- Semantic parsing for 63 languages, including Go, Python, JavaScript, TypeScript, Java, Rust, C, C++, C#, Ruby, PHP, Swift, and Kotlin, plus inventory support for 137 additional language and filetype names. entire graph capabilities --json reports the installed build’s coverage.
- Definition lookup and focused relationship queries for callers, callees, inheritance, type usage, field access, and supported framework routes.
- Change-impact reports combining direct and transitive callers, callees, type consumers, data-flow relationships, same-container symbols, and files that historically change together.
- Entity-level semantic diffs between Git revisions, including added, removed, renamed, signature-changed, body-changed, and decoration-changed symbols, with heuristic dependent counts.
- Commit and Entire checkpoint analysis for reviewing changes in their repository context.
- Working-tree queries that include uncommitted edits by default, with explicit committed-tree queries and reusable caches for matching repository states and options.
- Full graph export through versioned NDJSON snapshots, stable symbol identifiers, a compact NDJSON format, and experimental SCIP export.
- Per-repository agent activation, which installs repository-specific guidance in AGENTS.md and CLAUDE.md.
- Machine-readable coverage, exclusions, warnings, and partial failures, with relation confidence and resolution metadata.
- Local analysis with no network requests, model calls, API keys, telemetry, or runtime grammar downloads.

## Setup

Two steps: install the plugin once per machine, then activate it in each
repository you want your agent to understand.

### Install

Entire Graph requires Entire CLI 0.10.0 or later and Git 2.36 or later on
`PATH`. Git 2.36 added the single-session object protocol Entire Graph uses to
inspect an object's type before reading its contents. The commands below are
the official ones from the [Entire CLI installation
guide](https://docs.entire.io/installation), which also covers Homebrew, Windows and
other channels.

On macOS or Linux:

```sh
curl -fsSL https://entire.io/install.sh | bash
```

Then **install the plugin** from the plugin index and confirm its version:

```sh
entire plugin install graph
entire graph version
```

`entire graph version` printing a release tag confirms that a versioned build
is active.

Rust is the default graph engine. Keep the CLI and its `standalone-graph`
companion together. The frozen Go engine remains available with
`ENTIRE_GRAPH_ENGINE=go`. Releases cover Linux and macOS on amd64 and
arm64, and Windows on amd64. Windows arm64 releases are discontinued.
Linux archives need glibc 2.28 or later, such as RHEL 8, Debian 12 or
Ubuntu 22.04. Each archive carries a signed build provenance attestation; see
[Release archives](docs/operations.md#release-archives).

### Activate it for your agent

Activation is per repository. Choose the installation that fits your team.

- **Codex only.** Use `entire graph setup detect` to check for Codex on
  `PATH`. Run `entire graph setup install codex --repo .` to add the guide
  and its `AGENTS.md` pointer. Undo that named installation with
  `entire graph setup uninstall codex --repo .`. Both actions accept
  `--dry-run` and leave Claude Code settings and hooks alone. See
  [Codex installation and removal](docs/agents.md#codex).
- **Standard setup.** This already covers Codex through `AGENTS.md` and
  **Claude Code** through `CLAUDE.md` and its local settings. To enable both,
  run the following command.

```sh
entire graph setup --repo .
```

If Entire Brain is installed too, also run `entire brain setup` — each setup
enables its own product, the two compose in either order, and both render the
same combined guide text.

Add `--strict` to save mandatory Graph/Brain tool-use rules for this repository.
The saved mode is shared by enabled products and inherited on later runs.
Use `setup --normal` to reset it. `agent-guide` inherits the saved mode;
`agent-guide --strict` or `--normal` previews an override without saving it.
The two flags are mutually exclusive. New repositories default to normal.

The command creates or updates these files:

- `.entire/agent-guide.md`: the agent operating guide. Generated in full and
  regenerated in full on each successful rerun; manual edits there do not
  survive.
- `AGENTS.md` and `CLAUDE.md`: created if absent; otherwise one managed block
  between `<!-- entire-agent:begin -->` and `<!-- entire-agent:end -->` markers
  is added or replaced. Text outside the markers is preserved.
- `.claude/settings.local.json` (per-user, keep it untracked): a Claude Code
  `SubagentStart` hook (`--no-claude-hook` skips it) and, only if you choose
  it, the status line `entire graph statusline`, which shows this session's
  estimated graph tokens, the indexed graph's size in nodes and edges, and how
  far behind HEAD the index is. At a terminal
  setup asks (default no); otherwise pass `--statusline`. When a settings scope
  already sets a status line, setup keeps yours unless you pass `--statusline`;
  `--no-statusline` skips the step. See [agent activation](docs/agents.md).

Review the three instruction files, then commit them together when the instructions should
apply to your team.

After that, the interface is your coding agent: start it with the new instructions,
then you ask a code question in plain language, the agent runs graph queries,
reads the code the graph points at, and answers with citations. A captured session
follows.

### Experimental opt-in graph hooks for Claude Code and Devin

The plugin ships three independent hooks. All are off by default. Enable any
combination in the environment that starts the agent or in trusted project
settings. Each hook returns only additional context and never blocks a tool.

```bash
export ENTIRE_GRAPH_PROMPT_CONTEXT=1  # first user prompt
export ENTIRE_GRAPH_EDIT_CONTEXT=1    # after each Edit, MultiEdit or Write
export ENTIRE_GRAPH_GREP_GUARD=1      # before a source search
```

**First prompt.** `UserPromptSubmit` skips system turns, background notifications,
blank input and slash commands without using the session's one search. It searches
the first 160 characters of the first nonempty line. Only results whose full
symbol name occurs in that line, ignoring case, contribute snippets. A body-only
match or an empty result adds one line naming `entire graph query`.

The hook recognizes a non-user `role` and leading envelopes such as
`<task-notification>` and `<system-reminder>`. Other metadata on a named
prompt event does not classify the turn. Legacy inputs without an event
name must be plain prompts (`prompt` or `user_input`, `session_id`, optional
`cwd` and `role`).

The prompt hook checks `entire graph version --json` once (3 seconds), then
searches the committed tree with `--head` (8 seconds). It retries on the working
tree within that budget only if an older binary rejects `--head`. A cold index
can take longer, in which case this session gets no prompt context.

**After an edit.** `PostToolUse` reads the working tree, including uncommitted
changes. For Edit and MultiEdit, the hook matches separate changed ranges
and excludes unchanged lines between them. When the tool supplies the
original file, the hook replays unique edits in order, discards overwritten
replacements and checks the result against the current file. A verified
edit keeps its location even if the replacement text occurs elsewhere.
Without the original file, the hook works backward. An earlier replacement
must be unique in the current file and in every possible result of undoing
later edits. If undoing an edit would produce more than eight versions,
the hook stops checking earlier edits. A deleted line must fall inside a
definition, and an empty replacement requires the original file. A Write
covers the file.

The hook matches edits to definition spans from `entire graph file` and asks
`entire graph impact` about up to eight definitions in one batch. The batch
can reuse a full working-tree snapshot across those definitions. The hook
labels truncated results and incomplete semantic analysis.

The two lookups share a two-second deadline. To locate replacements, the
hook considers up to 512 definitions and reads up to 1,048,576 characters.
Ambiguous locations contribute no matches. Without a confirmed match
the hook adds one line naming `entire graph impact`. Paths outside the
project are ignored.

**Source searches.** `PreToolUse` adds one line naming `entire graph query` for
source searches with Grep or simple Bash invocations of `rg`, `grep`, `egrep`,
`fgrep` and `git grep`. It checks parsed commands, file selectors and source
directories. A source type or glob can narrow a directory search. An explicit
Markdown file stays outside that scope. The guard treats a braced parameter
expansion as part of its argument, even when it contains quotes, nested
expansions or shell operators. An actual search following the closing brace
still qualifies. Quoted command text, unsupported command substitutions,
here-documents and filters on piped output produce no hint. The guard runs
neither the search nor the graph.

**In Devin.** The same plugin and switches apply. The edit hook covers `edit`
and `write`, and skips an edit that failed. The search hook covers `exec` and
`grep`, and adds its line after the search, because Devin ignores context from
`PreToolUse`. Edits through `apply_patch` add nothing. These hooks follow
[Devin's hook reference](https://docs.devin.ai/cli/extensibility/hooks/lifecycle-hooks)
and have not been run in Devin yet.

The graph payload budget for prompt and edit hooks defaults to 2048 bytes.
`ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES` sets it up to 16384 bytes. Nonpositive
values disable both lookups and invalid integers use the default. The heading
and indentation frame repository content as untrusted evidence.

The hooks fail open on missing Python, errors and timeouts. Graph lookups
require a POSIX host for process-group cleanup. The plugin uses `entire graph`
on `PATH` by default. `ENTIRE_GRAPH_BIN` can name an absolute path to `entire`
or a standalone `entire-graph` executable, including a path with spaces.
Trusted project settings can set this override. Prompt query text is visible
in local process listings.

In paired agent runs, a graph search tool call cost a whole agent turn and
raised tokens. Injecting the same answer into the prompt was token-neutral
(+0.7%, 95% CI about ±11%) and resolved slightly more tasks in two separate
stages, but neither difference was statistically significant.

## What to ask

Prompts are the interface. The commands are what the agent runs underneath;
you can also invoke them directly for manual inspection, debugging, or
automation. See the [command reference](docs/commands.md).

| Goal | Example prompt | Graph command |
| --- | --- | --- |
| Find the implementation | Find where request routing is implemented. | `query` |
| Read one definition | Show the definition of `ResolveRoute`. | `def` |
| Trace callers or callees | What calls `ResolveRoute`? | `neighbors` |
| Check the blast radius | What would changing `ResolveRoute` affect? | `impact` |
| Review a branch | Summarize the semantic changes from `main` to `HEAD`. | `diff` |
| Export the full graph | Export the repository graph as NDJSON. | `snapshot` |
| Inspect indexing health | Show parser coverage and affected files, including healthy results. | `health` |

## Example Session

The transcript below is a real captured session, recorded with pinned inputs: the
installed Entire Graph release, a fresh clone of `gorilla/mux` at commit `db9d1d0` with
no prior agent instructions, activation files committed, and Claude Code
2.1.233 (model Claude Fable 5) as the client. The prompt:

> Without changing any files, find where route matching is implemented in this
> repository, what calls it, and what is most likely to be affected if its
> behavior changes. Cite the relevant source.

The session's tool calls, in order (command syntax updated to the current
interface, the last command truncated):

```text
Bash: entire graph query --profile full "route matching implementation for incoming request paths"
Bash: entire graph impact --symbol Route.Match
Bash: entire graph impact --symbol Router.Match
Bash: sed -n 145,230p mux.go
Bash: sed -n 40,120p route.go
Bash: grep -n "func.*Match\|matcher\b" route.go regexp.go | head -40
Bash: sed -n 185,225p regexp.go; grep -n "\.Match(" mux.go route.go middleware.go ...
```

The first call is a graph query. That is the activation instructions at
work: Claude Code loads `CLAUDE.md` at session start and resolves its import
of the guide, so the agent reached for the graph before any grep.
Search returns ranked JSON evidence; the top hit for this query was
`Route.addMatcher` at `route.go:237` with `newRouteRegexp` at `regexp.go:41`
right behind it. The agent then asked for blast radius. The start of the
`impact` output it received, verbatim except for one line wrapped to fit:

```text
Index: cache-hit (49ms) | Query: 0ms | Total: 50ms
Impact: Router.Match (mux.go:151) def=151 span=151-182 [method in Router]
Blast radius: 1 caller (1 direct, 0 transitive), 0 callees, 3 type consumers,
  1 data flow, 7 co-change files, 29 siblings.
Callers (1 direct, 0 transitive; who breaks if behavior changes):
- Router.ServeHTTP (mux.go:203, def :188)
```

This example predates [verified working-tree reuse](docs/adr/0005-verified-working-tree-reuse.md).
The default view can report a hit after checking its inputs against HEAD.

Only after the graph queries did the agent read source, in narrow line ranges
around the reported locations. Its answer traced matching through
`Router.Match` (`mux.go:151-182`), `Route.Match` (`route.go:47-114`), and
`routeRegexp.Match` (`regexp.go:189-209`), and named what a change would
touch: handler dispatch and 404-vs-405 selection, route variables via
`setMatch`, URL reversing built by `newRouteRegexp`, and the CORS middleware
path through `getAllMethodsForRoute`. It also exposed a graph limit that the
agent verified against source: `impact --symbol Route.Match` reports zero
callers, while source inspection finds two direct call sites.

That last point is the working relationship to expect: graph output is
evidence for the agent to check against source, not an oracle. The
[supporting record](docs/evidence/2026-08-16-mux-agent-session.md) includes the
capture conditions, relevant agent and tool events, complete graph-command
outputs, and the final answer verbatim.

Activation succeeds when the managed guide and pointers are present and
`agent-guide` matches the installed guide for the same target and invocation.
In the [coordinated workflow](docs/agent-coordination.md), tasks that require
finding code start with a Graph query, preceded by a Brain brief in combined mode.
Use Graph for subsequent code and relationship questions. Ground claims in
inspected source and executed verification.

## Benchmarks

To put entire-graph to the test, we ran it through
[LoCoMo](https://github.com/snap-research/locomo), the standard benchmark for
one hard skill: finding a single small detail buried in a pile of text. LoCoMo
asks over 1,500 questions about long conversations that span many sessions and
scores whether the tool can find the right piece of evidence.

On identical questions, entire-graph found the right evidence more often than
any of the seven other systems we tested, including graphify, mem0, and cognee.

| System | LoCoMo | Index-time tokens | Version tested |
| --- | --- | --- | --- |
| **entire-graph** | **94.74** | **0** | [#104](https://github.com/entireio/entire-graph/pull/104) branch, 2026-08-14 (pre-merge) |
| [mem0](https://github.com/mem0ai/mem0) | 93.83 | 50.85M | commit [`4debc58`](https://github.com/mem0ai/mem0/commit/4debc58a83377b18be81ae1e5969a300736b2fac) |
| [cognee](https://github.com/topoteretes/cognee) | 92.86 | 12.35M | commit [`38eece5`](https://github.com/topoteretes/cognee/commit/38eece5bbb0cb9f5706fed908abd16dba0f5505e) |
| [bm25](https://github.com/dorianbrown/rank_bm25) (lexical baseline) | 91.88 | 0 | [0.2.2](https://github.com/dorianbrown/rank_bm25/releases/tag/0.2.2) |
| [codebase-memory-mcp](https://github.com/DeusData/codebase-memory-mcp) (cmm)  | 91.30 | 0 | [v0.9.0](https://github.com/DeusData/codebase-memory-mcp/releases/tag/v0.9.0) |
| [graphify](https://github.com/Graphify-Labs/graphify)  | 87.34 | 0 | [0.9.37](https://github.com/Graphify-Labs/graphify/releases?page=3#release-v0.9.34)|
| [letta](https://github.com/letta-ai/letta) | 84.68 | not projectable | [0.16.8](https://github.com/letta-ai/letta/releases/tag/0.16.8) |
| [supermemory](https://github.com/supermemoryai/supermemory)  | 82.08 | hosted | [server-v0.0.7-rc.2](https://github.com/supermemoryai/supermemory/releases/tag/server-v0.0.7-rc.2) |

See [benchmarks](docs/benchmarks.md) for full methodology, per-category results,
retractions, and reproduction steps.

## Working tree and cache

The interactive query family (`query`, `def`, `explain`, `neighbors`, and
`impact`) reads the working tree by default. The installed agent guide explicitly
uses `--head` to query the committed tree. Drop that flag when uncommitted
edits affect the answer. Bulk streams
(`snapshot`, `symbols`, `edges`) and ref-based analysis (`diff`, `commit`,
`checkpoint`, `risk`) default to committed state.

Range commands (`diff`, its alias `analyze`, `commit`, `checkpoint`,
`relation-diff`, and `risk`) require `--repo` to name the checkout root,
including the root of a linked worktree.
They reject subdirectories rather than silently analyzing the entire checkout.
To narrow a diff, use root-relative path filters, for example
`entire graph diff --repo /path/to/checkout --base main --head HEAD -- src/`.
`diff main HEAD` is short for `--base main --head HEAD`. A path filter before
`--` must name a path, and one after `--` that matches no changed file, or
only files the graph does not index, gets a `W_PATH_FILTER_NO_MATCH` warning.

Queries can write a derivative local cache; they never modify repository files.
Default working-tree queries compare the listed files and raw input bytes
with a pinned HEAD tree before using its cache and store. For verified
body-only edits, an [in-memory overlay](docs/operations.md#working-tree-queries)
can reuse unchanged files’ parsed declarations. Graph rebuilds if the
interface changes or verification fails. `--head` reads committed content
directly even when the checkout has edits.

Cache state is visible where the format reports it: the default `query` JSON
carries `stats.index_cache_hit`, and `impact`/`neighbors` text output opens
with an `Index: cache-hit`/`cache-miss` line. `query --format text` does
not report cache state.

`entire graph index` prewarms one committed-tree variant and
defaults to profile `full` while plain `query` defaults to `fast`. A default
`index` run warms the guide's `--profile full --head` query when the other
cache inputs match. Verified working-tree queries can reuse the same entry.
Only `explain`
requires `--cache-dir` or `ENTIRE_PLUGIN_DATA_DIR` to cache lookups. Cache
locations, key inputs, and prewarming are documented in
[operations](docs/operations.md#cache).

The native parser defaults to one worker per physical core. If the system
cannot report physical cores, it uses the available logical CPUs. To use
more or fewer workers, run `entire graph index --workers 4` or set
`ENTIRE_GRAPH_WORKERS=4`. The flag overrides the environment variable.
Logical CPU availability, `GOMAXPROCS`, and memory headroom still apply.
Both settings accept positive integers and apply to `index`, `health`, `snapshot`,
`symbols`, and `edges`. Changing the limit preserves file order and reuses
the same cache entries. See the [worker benchmark](docs/benchmarks.md#parallel-file-parsing).

## Indexing health

```sh
entire graph health
entire graph health --repo . --json
entire graph health --refresh
```

Health defaults to committed `HEAD` and profile `full`. It reuses the matching
index or announces and builds one; `--refresh` forces a rebuild. The report
includes revision, profile, cache freshness, source totals, unique flagged
files, language/category breakdowns, diagnostic details, intentional skips and
every skipped path with its reason (submodule, symlink, nested repository,
built-in directory rule, unrecognised extension, size, minified).
`doctor` remains unchanged.

The degradation threshold is **5% of eligible source files**, inclusive.
Multiple diagnostics for a file count once. Documentation, configuration and
data do not dilute the denominator; minified/oversized skips are excluded from
the numerator. Existing unsafe and empty/unusable-graph safeguards still apply.
Diagnostics remain available below the threshold, including query warnings.
These are parser limitations, not a verdict that the source code is invalid.
See [health accounting and cache behavior](docs/operations.md#graph-health).

## Limits

Static analysis is heuristic. Calls through interfaces, reflection, dynamic
dispatch, and generated or runtime-wired code can be missed or unresolved.
The captured session above shows one such case. Dependent counts are guidance
for inspection, not compiler facts. Files the parser cannot handle surface as
machine-readable partial failures rather than silent gaps.

[Language coverage](docs/language-support.md) has two tiers: 63 languages with
semantic parsing, and inventory-only filetypes that get file and symbol
structure without call or type analysis. Check the current build with
`entire graph capabilities --json`.

Entire Graph is code intelligence for the repository your agent is working in:
ranked search, relationships, and change impact grounded in source. It does _not_
store user or conversation memory, run in the background, or expose its own MCP
server. The full data-flow and write-surface description, including what runs
caller-provided commands, is in
the [trust and security](docs/trust-and-security.md) documentation.

## Documentation

- [All Documentation](docs/README.md)
- [Command reference](docs/commands.md)
- [Environment variables](docs/environment.md)
- [Agent activation and verification](docs/agents.md)
- [Search results and ranking](docs/search.md)
- [Operations: installs, cache, troubleshooting](docs/operations.md)
- [Rust engine, native packages and rollback](docs/rust-engine.md)
- [Trust and security](docs/trust-and-security.md)
- [Language support](docs/language-support.md)
- [Benchmark methodology and evidence](docs/benchmarks.md)

Please report problems in [GitHub Issues](https://github.com/entireio/entire-graph/issues)
or open a pull request. Thank you! ❤️

## License

Entire Graph is distributed under the [MIT License](LICENSE).
