# Environment variables

Set a variable on one invocation to try it without changing later commands.

```sh
ENTIRE_GRAPH_WORKERS=2 entire graph index --repo . --head
ENTIRE_GRAPH_VERIFY_BLOCK=off entire graph query --repo . --format agent --query "read configuration"
```

The CLI captures several variables at startup. The tables list the commands
whose behavior they affect. A command can use a setting through a shared
reader, even on a cache hit. See the [command reference](commands.md) for flags.

| Commands in the tables | Included commands |
| --- | --- |
| Indexing | `index`, `health` |
| Record exports | `snapshot`, `symbols`, `edges` |
| Lookups | `def`, `neighbors`, `impact`, `explain`, `file`, `path`, `entry-points`, `unused`, `cycles`, `check-imports` |
| Search | `query` and its alias `search` |
| Change analysis | `diff`, its alias `analyze`, `commit`, `checkpoint`, `risk` |

`relation-diff` compares snapshots. It uses the lookup reader for the working
tree and the current commit, and builds other revisions without that cache.
`risk` runs change analysis and can also load the current committed snapshot
for impact evidence. `snapshot-query` reads a saved compact snapshot directly.

## Invocation logging

`ENTIRE_GRAPH_LOG=1` enables [local invocation logging](operations.md#invocation-logging)
for one Graph process. `ENTIRE_GRAPH_LOG=0` disables it. Both override the
user setting written by `entire graph configure --log=true` or `--log=false`.
Logging defaults to off. Graph warns and ignores other nonempty values.
Logs under `$ENTIRE_PLUGIN_DATA_DIR/log` may contain secrets and source code.

## Repository and cache

| Variable | Commands | Behavior |
| --- | --- | --- |
| `ENTIRE_REPO_ROOT` | Indexing, record exports, lookups, search, change analysis, `relation-diff`, `store`, `context`, `doctor`, `cache prune`, `stats`, `setup` and `agent-guide` | An explicit `--repo` wins. Otherwise use this directory, then discover from the current directory. Range comparisons require the checkout root. Setup and guide discovery skip the home directory unless explicitly selected. |
| `GIT_CEILING_DIRECTORIES` | Commands using implicit repository discovery above | A platform-separated list of boundaries for the upward search. A chosen repository bypasses discovery. |
| `ENTIRE_PLUGIN_DATA_DIR` | Indexing, record exports, lookups, search, `relation-diff`, `risk`, `store`, `context`, `doctor`, `cache prune`, `stats` and `statusline` | The cache directory after `--cache-dir` where accepted. `doctor` also reports and tests the plugin directory itself. `--no-cache` disables caching where supported. |
| `XDG_CACHE_HOME` | On Unix systems using XDG, the cache users above except `explain`. Also the prompt hook | The platform fallback is `entire-graph` under the user cache directory. Unix normally uses `~/.cache`, macOS uses `~/Library/Caches` and Windows uses `LocalAppData`. The prompt hook separately keeps its session marker under `XDG_CACHE_HOME` or `~/.cache`. |
| `XDG_CONFIG_HOME` | Indexing, record exports, lookups, search, change analysis, `relation-diff`, `store`, `context` and `statusline` | Read [private ignore rules](operations.md#private-ignore-rules) from `$XDG_CONFIG_HOME/entire/graphignore`. An unset or relative value uses `~/.config/entire/graphignore`. |
| `ENTIRE_CLI_VERSION` | `doctor`, `setup` | Entire supplies its version. `doctor` reports it. With a nonempty value, setup can probe the registered Claude hook through the Entire CLI on `PATH`. |

`explain` uses a cache only with a flag or plugin directory. A relative
repository cache path starts at the checkout root, even for a subtree.
`stats` takes the path as given. `statusline` uses the session's checkout
from its input, independently of `ENTIRE_REPO_ROOT`. See [cache locations](operations.md#location).

## Engine and limits

| Variable | Commands | Behavior |
| --- | --- | --- |
| `ENTIRE_GRAPH_ENGINE` | Indexing, record exports, lookups, search, change analysis, `relation-diff`, `store`, `context`, `statusline`, `doctor` and `capabilities` | Unset, empty or `rust` selects Rust. `go` selects the frozen rollback engine. Unknown names fail engine resolution. `capabilities` reports routing without launching a parser. |
| `ENTIRE_GRAPH_RUST_BINARY` | The engine consumers above except `capabilities` | Absolute path to a trusted executable. Overrides the bundled or sibling `standalone-graph` for Rust. The Go engine ignores it. `doctor` probes the selection. An override binds cache keys to the binary digest. |
| `ENTIRE_GRAPH_WORKERS` | Indexing and record exports | Positive integer. `--workers` wins. Native parsing defaults to physical cores, falling back to available logical CPUs. CPU availability, `GOMAXPROCS` and memory headroom can further reduce parallelism. |
| `ENTIRE_GRAPH_MAX_FILES` | Indexing, record exports, lookups, search, `relation-diff`, the snapshot in `risk`, `store`, `context` and `statusline` | Maximum files in a provider listing. Unset, empty or invalid uses 200,000. Zero or negative removes this cap. Truncation reports `W_FILE_LIMIT`. Search's `--max-indexed-files` bounds a separate selection step. |
| `ENTIRE_GRAPH_MAX_PARSE_BYTES` | Indexing, record exports, lookups, search, `relation-diff`, the snapshot in `risk`, `store`, `context` and `statusline` | [Per-file parser limit](commands.md#set-the-per-file-parser-limit) in bytes, from 1 to 2,147,483,647. Unset or empty uses 4 MiB. Larger files retain a file record and report `E_FILE_TOO_LARGE`. Change analysis keeps its own 4 MiB bound. |
| `ENTIRE_GRAPH_MEMORY_LIMIT_BYTES` | Indexing, record exports, lookups, search, change analysis, `relation-diff`, `store`, `context` and `stats` | [Command memory budget](commands.md#command-memory-limit) in bytes. A sample over the limit stops the command with exit 6. Unset or empty leaves adaptive memory management in place. Invalid limits exit 1. |
| `ENTIRE_GRAPH_EXTENSION_ALIASES` | Indexing, record exports, lookups, search, change analysis, `relation-diff`, `store`, `context`, `statusline` and `capabilities` | [Map custom suffixes](commands.md#map-a-custom-extension-to-a-language) to existing parsers, for example `.pycustom=Python,.localgo=Go`. Empty or unset leaves routing unchanged. Built-in suffixes are reserved. |
| `ENTIRE_GRAPH_SWEEP_DIR_BUDGET` | Working-tree listings in search, lookups, record exports and `relation-diff` | Bounds the scan for Git directory pointers, including under ignored directories. Default 20,000 directory admissions or entries, also used for invalid input. Zero or negative removes this budget. Exhaustion can exclude possible Git metadata directories and reports `W_GITDIR_SWEEP_BUDGET`. |

`store` and `context` use the engine, file limits and extension aliases to
identify a compatible committed store. `statusline` checks index identity
and counts. These reads do not build the graph. A search session also checks
the file limits and extension aliases before replaying a result.

The Go runtime also reads `GOMAXPROCS` and `GOMEMLIMIT` for the host process.
The latter is a soft Go memory target. It does not cap the Rust companion
or set an exhaustion exit code.

## Search store

| Variable | Commands | Behavior |
| --- | --- | --- |
| `ENTIRE_GRAPH_SEARCH_STORE` | Indexing, search, lookups, `relation-diff` and the snapshot in `risk` | Automatic SQLite reads and writes are on when unset. A **set but empty** value, `0`, `false`, `off` or `no` disables them. Case and surrounding whitespace are ignored. Other values enable them. |
| `ENTIRE_GRAPH_SEARCH_STORE_KEEP` | Indexing and snapshot publication | Keep the newest three entries by default, shared across local worktrees. HEAD trees are protected separately. Hosted scopes stay separate. Invalid input uses three. Zero or negative disables [entry eviction](store-contract.md) and worktree reclamation. |

Disabling automatic use still allows explicit `store` and `context` reads.
With eviction enabled, the recency window also has a 1 GiB budget. The newest
store, the one being published and stores for the current HEAD tree are
protected. See the [store contract](store-contract.md).

## Query output and replay

These settings apply to `query` and `search`, including calls made by the
prompt hook. Leave the replay paths unset for fresh answers.

| Variable | Behavior |
| --- | --- |
| `ENTIRE_GRAPH_REFERENCE_BLOCKS` | Optional comma-separated list of `container-map`, `signature-types`, `type-card` or `all`. Off by default. `--reference-blocks` and the individual block flags add to this list. Unknown names fail. |
| `ENTIRE_GRAPH_VERIFY_BLOCK` | `on` by default. `--verify-block on`, `--verify-block off` or `--omit-verify` takes precedence. Turning verification output off conflicts with verification decorators and a configured presearch file. |
| `ENTIRE_GRAPH_PRESEARCH`, `EG_PRESEARCH` | Path to a trusted, already rendered answer. The first variable wins when nonempty. An eligible query returns this payload before repository discovery or session replay. An unreadable or empty file is an error. |
| `EG_SEARCH_SESSION` | State file for one task. Unset or blank disables session replay. Use a separate private path for each task. After the cap, later queries can replay the first saved answer even when the query text changes. |
| `EG_MAX_SEARCHES` | Number of live searches before replay, default 1. Zero or negative disables replay. A noninteger fails. A positive explicit cap without a session path warns and runs uncapped. |

`--in` and `--ranking graph` bypass both replay paths. A missing, unusable or
out-of-scope session record falls back to a live search. Replay checks the
committed identity and admitted paths but can miss working-tree edits.

## Agent integrations

The three hook switches default to off. Each accepts `1`, `true`, `on` or
`yes`, ignoring case and surrounding ASCII whitespace. The plugin hooks
run separately from `entire graph hook claude-subagent-start`.

| Variable | Reader | Behavior |
| --- | --- | --- |
| `ENTIRE_GRAPH_PROMPT_CONTEXT` | `UserPromptSubmit` | On the first eligible prompt, probe `version` and run `search --head`. A binary that rejects `--head` gets one working-tree fallback. |
| `ENTIRE_GRAPH_EDIT_CONTEXT` | `PostToolUse` | After an Edit, MultiEdit or Write, use `file` and, for matching symbols, `impact` on the working tree. |
| `ENTIRE_GRAPH_GREP_GUARD` | `PreToolUse` | Suggest a graph query before a recognized source search. The guard runs neither command. |
| `ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES` | Prompt and edit hooks | Graph payload budget in bytes. Default 2,048, maximum 16,384. Invalid values use the default. Nonpositive values disable both lookups. |
| `CLAUDE_PROJECT_DIR` | Prompt and edit hooks | Select the project directory before the event's `cwd`, then the process working directory. |
| `ENTIRE_GRAPH_BIN` | Prompt and edit hooks, statusline shell wrapper | The hooks prefer this trusted command over `entire graph` on `PATH`. Use an absolute path to `entire` or `entire-graph`. The wrapper tries `entire graph statusline` first, then this executable with `statusline`, then `entire-graph` on `PATH`. |
| `CLAUDE_CONFIG_DIR` | `setup`, `stats` | Claude settings and project transcripts. Defaults to `~/.claude`. |
| `CODEX_HOME` | `stats` | Look for Codex rollouts under `sessions/` here, default `~/.codex/sessions/`. Explicit `--sessions-dir` or `--transcript` selects the input instead of automatic host discovery. |

## Terminal output

| Variable | Commands | Behavior |
| --- | --- | --- |
| `NO_COLOR`, `ENTIRE_GRAPH_FORCE_COLOR`, `FORCE_COLOR`, `TERM` | Text output of `diff`, `analyze`, `commit` and `checkpoint`, plus shared warnings in record exports, `setup`, `def`, `neighbors`, `impact`, `path` and `risk` | Nonempty `NO_COLOR` wins. Otherwise either nonempty force variable enables color, even on a pipe. Otherwise `TERM=dumb` disables color and the renderer checks for a character device. |
| `ACCESSIBLE`, `NO_COLOR`, `TERM` | `setup` and interactive `impact` progress | Nonempty accessibility or no-color settings, or a `dumb` or `cygwin` terminal, select plain output. |
| `LC_ALL`, `LC_CTYPE`, `LANG`, `WT_SESSION`, `TERM_PROGRAM` | `setup` | The first nonempty locale selects Unicode marks for UTF-8. Without a locale, Windows Terminal or `TERM_PROGRAM=vscode` enables them. |
| `COLUMNS`, `NO_COLOR` | `statusline` | Trim segments to a positive column count, default 120. Nonempty `NO_COLOR` disables color. |

## Diagnostics and internal inputs

- `doctor` checks `PATH` for Entire installations and uses `PATHEXT` on Windows.
- `ENTIRE_GRAPH_PPROF` names a profile output directory for any command in
  a development build with the `pprof` tag. Ordinary builds ignore it.
- `ENTIRE_GRAPH_HEADER_MACROS_FILE` is supplied by the host to Rust change
  workers for C-family change analysis. The host prepares the macro list.
  Users do not need to set it.
