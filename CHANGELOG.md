# Changelog

All notable changes to Entire Graph are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Entries describe user-visible behavior. Nightly prereleases
(`vX.Y.Z-nightly.*`) are snapshots of the development branch and are not listed
here. Releases before 0.5.0 have no hand-written entry: their contents are the
auto-generated notes on
[the releases page](https://github.com/entireio/entire-graph/releases).

## [Unreleased]

### Added

- Exit codes say whether a lookup found anything. `query`, `def`,
  `neighbors` and `impact` exit 2 when nothing matches exactly and 3 when a
  name matches more than one definition. The answer is still printed in every
  format, and stderr gets a one-line reason. `index --strict` and
  `health --strict` exit 4 when any file failed to analyze or health is not
  `ok`; the partial graph is still cached and reported. Errors stay at 1.

- Flags accept `--flag=value`. A flag that takes one value is an error when
  given twice instead of silently keeping the last one. `query` takes its
  positional query anywhere among the flags. `--format json` works on every
  command with JSON output, and `--json` is accepted as its alias, including
  on `query` and `neighbors`.

- Outside a Git repository, or where HEAD has no commit yet, commands say so and
  name `--repo` instead of printing a raw Git command line.

- `impact --depth N` for N above two and `impact --depth all` trace incoming
  dependencies and show paths to covering tests. Depths one and two keep
  the existing overview. Use `--max-nodes`, `--max-edges`, `--max-paths` and
  `--max-path-steps` to bound the walk. When a budget stops the search,
  JSON reports the reason and marks counts as lower bounds.

- Experimental `query --ranking graph` uses personalized PageRank over calls
  and type references to rerank semantic matches. Exact symbol and path hits
  keep their positions. `--ranking current` remains the default.

- The full profile infers Go `IMPLEMENTS` edges from method signatures.
  Interface calls still point to the interface method. With one to eight
  matching types, they also get candidate `CALLS` edges to the implementations.
  Graph can follow receivers through fields, package variables and factory
  functions with a single result.

- Vue components now own setup bindings such as `defineModel` and link to
  methods in external `<script src>` files through `CONTAINS`. Graph follows
  Pinia, Vuex and composable bindings to record calls and property reads.

- Vue templates now link components to handlers and rendered children with
  `CALLS` edges. Full snapshots include `render_site` evidence for resolved
  tags. Parent listeners emit `LISTENS_ON` edges and inline event emissions
  produce `EMITS` edges.

- The full profile links Jest and Vitest spec files to the symbols their
  tests exercise. Each `TESTS` edge starts at the file ID and records the
  call as `test_call` evidence. `query` and `context` can suggest the spec
  at that line, including calls inside named callbacks and local helpers.

- In JSX and TSX, `neighbors` and `impact` now show the enclosing symbol
  that renders a component. Resolved tags share a `CALLS` edge with any
  ordinary call to the same declaration. Full snapshots keep ordinary call
  evidence first, followed by `render_site` entries in source order with
  the opening line and tag name. The eight-entry limit reports omitted
  sites through `EVIDENCE_TRUNCATED` and `evidence_dropped`.

- Go functions and methods now emit `HANDLES_GRAPHQL` edges for operations
  and root fields in direct `graphql.NewRequest` string arguments and in
  literals marked `#graphql` on the first line.

- `snapshot`, `symbols` and `edges` take `--output <path>`, which writes the
  record stream to a file instead of stdout. The bytes are the ones stdout
  would have received. Saving a compact snapshot used to require a shell
  redirect, and the shell chooses the encoding: Windows PowerShell 5.1's `>`
  is `Out-File`, whose default is UTF-16LE, so the documented
  save-then-`snapshot-query` flow produced a file the loader could not read.
  A refused invocation never opens, and so never truncates, the destination,
  and the path is judged by the same rule `index --report` uses: inside a
  scanned checkout it was chosen by the repository, so a committed symlink
  there is refused instead of followed; outside one it is yours and is written
  as before.

- `setup` can install the Claude Code status line, opt-in: a `statusLine`
  running `entire graph statusline` in the per-user
  `.claude/settings.local.json`, merged into existing settings and added once.
  At a terminal setup asks (default no); otherwise it installs only with
  `--statusline`. It does not ask when ours is installed or another status
  line is set. The line shows this session's estimated graph tokens, never
  prices; when HEAD is indexed, the graph's size as `N nodes | M edges`, the
  counts `entire graph index` reported, in full; and, when HEAD has no index,
  how many commits behind (at most 5) the nearest indexed first-parent
  ancestor is, else `not indexed`. The line shows no index state when there
  is no commit yet, when git cannot be run on the checkout (metadata
  validation or the HEAD read fails), or when the index state cannot be read.
  Each complete committed-tree cache entry gains a small `<key>.counts.json`
  beside it, which the status line reads; entries built earlier gain theirs
  the next time `index` runs. Outside a checkout it prints nothing. A
  project-local status line overrides the shared
  and user ones, so when `.claude/settings.local.json`,
  `.claude/settings.json` or the user settings (`$CLAUDE_CONFIG_DIR/settings.json`
  when that is set, else `~/.claude/settings.json`) already defines another,
  setup keeps it, writes nothing and says so. `--statusline` installs ours
  anyway, overriding a shared or user line in that repository; one already in
  `settings.local.json` is never replaced, except a legacy line running
  `scripts/entire-graph-statusline.sh`: setup names it and the command to switch
  to, and `--statusline` replaces it. `--no-statusline` skips the step
  without reading any settings, and `--no-claude-hook` does not skip it. A
  malformed `settings.local.json` stops setup only at a step that rewrites it,
  and the error names that step's opt-out. A settings file that cannot be read
  (malformed, or a symlink or other non-regular file in the repository) skips
  only the status line, and says so; `--statusline` installs it anyway.
- `graph context --allow-ancestor N` (opt-in, N at most 5) answers an exact store
  miss after a new commit from the newest of the N nearest first-parent ancestors
  that has a store under the same provider version and ignore policy, when the
  complete list of changed paths is at most 5% of its indexed files. Records in
  changed files are withheld and the response carries a typed `stale` block
  (`ancestor_commit`, `ancestor_tree`, `commits_behind`, `changed_files`,
  `excluded_records`). Without the flag the output is unchanged. `graph store` stays
  exact and now refuses a store whose recorded tree differs from its key's.
  `capabilities --json` advertises it as
  `optional_local_only_features.context_allow_ancestor: true`.
- Every warning and partial failure now carries a machine-readable
  `effect_scope` (schema 1.6): `file` when what it says may be missing is
  confined to the file it names (its symbols, and relations that start or end at
  them), `snapshot` when it is not bounded by one file. This includes the
  `warnings` of `diff`, `commit` and `checkpoint` results, so a consumer can
  tell an oversized JSON file from a narrowed corpus without parsing
  `effect_on_semantic_completeness`. Every code the provider emits is
  classified. `capabilities --json` advertises it as
  `optional_local_only_features.partial_failure_effect_scope: true`, and the
  snapshot header lists `partial_failure_effect_scope` in `schema_features`.
  The schema minor bump rebuilds cache entries written without the field.

### Changed

- Rust is now the default graph engine. Release archives include the Go CLI
  and its required Rust companion. Set `ENTIRE_GRAPH_ENGINE=go` for the
  frozen Go fallback. The first Rust lookup uses a separate cache.
  Windows arm64 release builds have ended.

- Default working-tree queries and lookups can reuse the committed cache
  and SQLite store after checking the file list, source bytes and other
  inputs against HEAD. For verified body-only edits, Graph can reparse just
  the edited files and rebuild relations in memory. This counts as a cache
  miss. Graph rebuilds from scratch if verification fails or declarations
  change. Working-tree edits stay out of the committed cache.

- On a warm SQLite store, `query --head` selects candidate files before
  loading symbols and relations. Selective searches use less memory and
  existing stores remain usable. Indexing now streams signature relations
  and shares symbol records across indexes.
- Committed-tree queries, lookups, indexing and record exports can now reclaim
  older search and records cache versions after 24 hours without recorded use.
  Each family keeps its current version and the newest previous cache for
  rollback, even before the current build writes its first entry. If two
  previous versions cannot be ordered, both are kept.
  Cleanup skips newer or unrecognized versions, symlinked or junction directories,
  and versions whose locks are held or cannot be checked. Cache hits, including
  `graph store` and `graph context` reads, refresh `last-used.marker` at most
  once an hour. Builds older than the retained rollback version that predate
  the marker may need to rebuild a cache used only for hits.
- Rust now uses tree-sitter-rust 0.24.2 at ABI 14. Raw borrows
  (`&raw const`, `&raw mut`), `gen` blocks, async closures, precise captures
  and shebang lines now parse correctly. Identity revision 10 invalidates
  snapshots built with the previous grammar.
- The sqlite search store is now written and read by default. `index --head`
  and a cold `--head` lookup (`def`, `neighbors`, `impact`, `explain`) write it
  beside the gz cache entry, so `graph store` and `graph context` find it without
  `ENTIRE_GRAPH_SEARCH_STORE=1`. Set `ENTIRE_GRAPH_SEARCH_STORE=0` to disable
  automatic reads and writes. Both commands can still read an existing store.
  A store that cannot be written never fails the command and is never silent:
  `index` (a cold build, or a cache hit rebuilding a missing store) and a cold
  `def`, `neighbors`, `impact`, `explain` or `query` succeed with a
  `W_SEARCH_STORE_UNAVAILABLE` warning in their `warnings`, and lookups take the
  full snapshot load. `explain` gains a `warnings` array for this, present only
  when there is one, and its text form prints a `- warning` line after the
  declarations.
- `--head` `def`, `neighbors`, `impact` and `explain` answer from a focused
  subgraph read from the sqlite store instead of loading the full snapshot. On
  the Linux kernel a lookup drops from about 55 s and 16-46 GB of memory to
  about 1 s and under 200 MB. A name with no exact match still loads the full
  snapshot for the fuzzy lookup. Output is unchanged.
- When the search store cannot be written, text and agent `def`, `neighbors`,
  `impact` and `query` print a `- warning W_SEARCH_STORE_UNAVAILABLE` line after
  the answer, outside `--max-context-bytes`. The warning is no longer part of the
  completeness banner, `completeness_scope.in_scope_warnings`, or `query`'s agent
  `Coverage:` line and compact `!N W` count.
- `def --format json` keeps `W_SEARCH_STORE_UNAVAILABLE` in `warnings` when it trims
  its answer to `--max-context-bytes`; it counts against the budget. An answer
  that still does not fit returns the budget error with no output when one name
  was asked, and with several names is left out while the rest are written and
  the command exits non-zero.
- `stats` without `--sessions-dir` or `--transcript` reads transcripts from
  `$CLAUDE_CONFIG_DIR/projects/` when `CLAUDE_CONFIG_DIR` is set, as Claude Code
  writes them, instead of `~/.claude/projects/`.
- The Claude Code plugin no longer declares a status line; installing it does
  not turn one on. `scripts/entire-graph-statusline.sh` remains as a shim that
  runs `entire graph statusline` with its arguments, so settings that name it
  keep working. It runs `entire graph statusline` when `entire` is on PATH, else
  `$ENTIRE_GRAPH_BIN statusline`, else an `entire-graph` on PATH; the
  `ENTIRE_GRAPH_STATUSLINE_*` variables no longer apply.
- For Go functions and methods, `neighbors` (incoming or both directions)
  and `impact` now clarify that uses as values are excluded from callers.
  JSON keeps `W_VALUE_REFERENCES_UNMODELLED`. Text and agent output include
  a `grep` check, even after the “no callers” marker. In the full profile,
  `neighbors --relation X-ENTIRE:REFERENCES --direction in` finds method
  values passed as arguments and function values referenced by package
  variable initializers. Those initializers also produce file-level
  `USES_TYPE` edges for resolved types.
- `stats` JSON gains `gross_covered_bytes` and `gross_covered_est_tokens`: the
  size of the distinct existing files each graph locate result names, less the
  result's own bytes, summed over results (tokens are bytes / 4). It assumes
  nothing about what the agent would have read. The status line shows the
  token figure.
- `query --format agent` labels coverage `degraded` (compact `!D`) only when a
  partial failure can remove a code fact: one not confined to a single file
  (repo-ignore shortfalls, a spent analysis budget), or one in a source file.
  Failures confined to data, configuration or documentation files (JSON, YAML,
  TOML, XML, Markdown and the like) now give `Coverage: notice` (`!N`); they are
  still counted and listed. A repository whose only failures were minified JSON
  fixtures no longer opens every answer with `Coverage: degraded`. The marker a
  very small `--max-context-bytes` budget falls back to follows the same rule;
  it used to print `!D` for any partial failure. Known gap, tracked as a
  follow-up: configuration formats are exempt as a whole, so a parse failure in
  a file the graph does extract facts from (Terraform `.tf`, Compose or
  Kubernetes YAML, CUE) also gives `notice`.
- A `query` that matches nothing when no graph is built or cached now reports
  an explicit `completeness.health.status: ok` instead of omitting `health`.
- The agent guide that `setup` writes when Brain is enabled now says what a
  `remember --path` segment may contain: lowercase letters, digits and
  underscores, no hyphens. It is the rule Brain's own guide states
  (entireio/entire-brain#605).
- The Brain-enabled agent guide no longer says the write is available over MCP
  as the `brain_remember` tool. Brain removed its MCP surface in 0.4.0, and its
  own guide dropped the sentence then. With this and the `--path` rule above,
  Graph renders the same guide text as a Brain that includes
  entireio/entire-brain#605, so a repository's `.entire/agent-guide.md` no
  longer depends on which product ran `setup` last.
- The Brain-enabled agent guide now states the COR-2308 memories-first rule
  already on Brain main: memories are the default retrieval surface, the brief's
  precedent section lists each surfaced memory's source-session anchors, and
  transcript history is searched only as an explicit escalation
  (`entire brain query --source history`). With this, Graph renders the same
  guide text as current Brain (including the remember `--path` rule), so a
  repository's `.entire/agent-guide.md` no longer depends on which product ran
  `setup` last.

### Fixed

- Terraform `RESOURCE_DEPENDS_ON` edges stay inside the module directory
  that declares their target. `var.cidr` in one module no longer binds to a
  variable of the same name in another, and a resource reference no longer
  binds to a resource declared in another module. `local.NAME` now resolves to
  the `locals` block in the same module that declares `NAME`. A `module` block
  with a local `./` or `../` source links its arguments to the child module's
  variables, and `module.NAME.OUT` (or `module.NAME[KEY].OUT`) links to the
  child module's output. A name declared twice in one module gets no edge;
  `override.tf` and `*_override.tf` files do not count as declarations, and a
  module whose `source` an override replaces links to no child module.

- `diff A B` now compares the two revisions, as `--base A --head B` does.
  It used to read them as path filters that matched nothing, and printed
  "No semantic entity changes detected" with exit 0. A positional argument
  that names no path, such as an unknown revision, is now an error that
  points to `--base` and `--head`. A filter after `--` that matches no file
  changed in the range, or only files excluded by `.graphignore` or the
  vendored-tree rule, gets a `W_PATH_FILTER_NO_MATCH` warning.

- `risk` no longer prints a risk level when it had nothing to judge. An
  empty range, or a change whose entities are all in languages Graph only
  inventories (CoffeeScript or CSS, for example), reports `NOT ASSESSED` with
  the reason. JSON reports `overall_risk: "not_assessed"` and
  `not_assessed_reason`. A mixed change is judged on its analyzable entities,
  and `entities_not_assessed` counts the rest. A range that changes only files
  Graph has no parser for says how many it skipped. `risk` also accepts a
  `BASE..HEAD` range. JSON consumers that switch on `overall_risk` must
  handle the new `not_assessed` value; `format_version` stays 1 because the
  report only gains a value and fields.
- Tests are no longer counted as callers. `risk` reports them as
  `test_callers` and recommends their files, but they do not raise the level:
  `direct_callers` and `transitive_callers` now count production callers only,
  and the direct test callers the graph resolves are discounted from the
  short-name dependent count `risk` classifies by.
  `neighbors` lists them under `Test callers` (marked `[test]` in its
  byte-limited agent form), `impact` under `Tests`, and both drop them with
  `--exclude-tests`. JSON endpoints carry `test: true`.
  Rust functions inside a `#[cfg(test)]` module (or the module an inner
  `#![cfg(test)]` sits in) and files named `*_tests.rs` or `*_test.rs` are now
  test code, whatever they call. In the full profile
  each function in such a module gets a `TESTS` edge to its file: `test_scope`
  evidence for a `#[test]`-style function, `test_support` for any other, such
  as a setup helper. A test also gets `test_scope` `TESTS` edges to the code
  it calls through resolved calls. A test that reaches a symbol only through a
  helper is a test caller, and the helper is listed under `Test helpers`
  (`test_support: true` in JSON), never as a test to run.
- `diff` dependent counts only include references from the changed entity's
  language family. A TypeScript `parse()` no longer counts as a dependent of a
  Rust `parse()`.

- A file that ran out of parse time while other files were parsing is parsed
  once more on its own before the timeout is reported, for at most eight
  files per run. On macOS the parse
  budget counts the CPU time of the whole process, so files parsed in
  parallel spent each other's budget and lost their symbols.

- A snapshot carrying `E_PARSE_TIMEOUT` is no longer stored in the search or
  records cache. Previously the next `index` replayed the timeout as a cache
  hit until `--force`. `index` reports such a snapshot with the run warning
  `W_SNAPSHOT_NOT_CACHED`.

- A cache entry that is present but cannot be read is still rebuilt, and the
  result now carries the run warning `W_CACHE_ENTRY_REBUILT` saying why the
  call was slow. `index` text output names run warnings below the warning
  count.

- Kotlin methods in single-line classes no longer trigger spurious parse
  errors. Python now resolves calls through typed `self` attributes, calls
  to functions that share a method’s name and constructors captured by
  closures, while respecting local shadowing.

- JavaScript, TypeScript and Vue imports now use root `jsconfig.json` when
  `tsconfig.json` is absent. Graph resolves multiline named imports, renamed
  calls and lazy imports with bundler comments. Sibling functions in a
  composable can call each other, and a method can call a same-named import.
  Method parameters no longer count as callback arguments. Bare HTTP verbs
  imported from client helpers no longer count as route registrations.

- TypeScript imports and calls now follow local `tsconfig.json` `extends`
  arrays, resolve path aliases against the effective `baseUrl` and find
  files such as `foo.shared.ts` for `./foo.shared`. For duplicate aliases,
  the child config wins, followed by later parents in the array.

- SQL migrations can use CockroachDB `table@index` references and table
  locality clauses (`LOCALITY GLOBAL` and `LOCALITY REGIONAL BY TABLE IN
  PRIMARY REGION`) without spurious parse errors. The Rust preview now
  matches Go's IDs for quoted and unnamed SQL indexes. Parser identity
  revision 19 refreshes cached snapshots. Both engines continue to accept
  PostgreSQL comments on constraints, conversions, policies, rules,
  statistics, event triggers, foreign data wrappers and tables, large
  objects, procedural languages and routines while validating index comments.

- A same-file rename now requires a unique best match in both directions.
  When multiple old or new symbols tie, Graph reports separate removals and
  additions instead of choosing a different rename across runs or claiming a
  cross-file move.

- `DATA_FLOWS` edges now combine evidence from both endpoints. The stream
  emits each edge after scanning the later endpoint file. The eight-item
  limit and `evidence_dropped` count apply across both endpoints. Graph
  retires `W_DATA_FLOW_EVIDENCE_UNMERGED` and rebuilds older graph caches.

- C++ parsing now recognizes libc++ namespace and declaration macros.
  Python parsing handles 3.14 template strings in declarations and import
  scopes. Graph rebuilds older caches at identity revision 17.

- A decorated Python function or class now starts at its first decorator, and
  a C++ template at its outermost `template<...>` head, so a `[complete]`
  search result shows the whole definition instead of starting at `def`,
  `class` or the declaration after the head. `start_line`, `body_hash`,
  `def`, `impact` and the SCIP definition line follow the new start, and an
  edit to a decorator or template head is now a body change in `diff`, while
  a rename with an unchanged body is still a rename. Relations are unchanged
  apart from evidence line ranges, which follow the new start: the relation
  scans still read each declaration from its own first line, so a call in a
  decorator, such as `@retry(3)`, stays with the module.
  Signatures and symbol IDs are unchanged. The identity revision moves to 16,
  so cached graphs are rebuilt
  ([#325](https://github.com/entireio/entire-graph/issues/325)).

- Markdown extraction now tracks code fences, so a `# comment` inside a fence
  is no longer reported as a section and a closing fence is no longer a second
  code fence. The scanner recognizes `~~~` fences and up to three columns of
  indentation relative to the document or list item. A fence in a list ends
  at its closer or when the item ends. An unmatched top-level opener is an
  ordinary line. This re-keys later `code_fence_N` symbols (identity revision 15)
  ([#324](https://github.com/entireio/entire-graph/issues/324)).

- `index`, and every other command that runs Git on a checkout, no longer
  refuses a repository whose `.git/config` has a single plain `[include]`
  naming a file beside it, such as the `[include] path = ovnfs-remotes` line
  the ovnfs checkout manager writes. That file is opened with the same rooted,
  regular-file, no-symlink and size checks as the config, and its contents get
  the same checks where Git reads them. Any other include is still refused:
  a path with a directory part, `~` or `%(prefix)/`, a second include, an
  include inside the included file, `[includeIf]`, or a missing, unreadable or
  special file. The refusal message now says which include form is read
  ([#425](https://github.com/entireio/entire-graph/issues/425)).

- A read-only mount inside the repository on Linux, such as the one the Claude
  Code sandbox places at `.claude/.cc-writes`, no longer fails every
  working-tree command with `worktree preflight declined`. A directory that is
  itself a mount point is now skipped without being opened: the run lists files
  through the bounded filesystem fallback (`W_GIT_WORKTREE_FALLBACK`), reports
  the skipped directories in a `W_WALK_MOUNT_SKIPPED` warning, and never reads
  source at or below them, even for files Git tracks there. Redirects, mounts
  met below an admitted directory, and mount boundaries on macOS, the BSDs and
  Windows still fail closed. `--head` queries were not affected.

- `query` now reports the share of matched query-term weight retained by
  automatic file selection in `preselection_confidence`. A score of 1 means
  the selected files cover every term found in the files read during
  preselection. Explicit `--max-indexed-files` limits still omit the score.
  The previous metric, the relative score gap at the cutoff, still controls
  widening and appears as `preselection_boundary_gap` when rank fusion ran.
  A tie reports zero. File selection and ranking are unchanged.
  If the selection misses every file matching a term, agent and text output
  warn even when there are no results and suggest the exact identifier or
  `--index-all-files` (#273).

- `query --format json`, `ndjson` and `text` no longer fail with
  `search result context exceeds byte budget` when a step that runs after the
  byte fitter adds bytes the ceiling no longer has room for. The payload is
  held to `--max-context-bytes` once more before the blocks that describe its
  hits (VERIFY, the container map, outlines) are built, and a payload over it
  gets smaller instead: redundant tail fragments go first, then the type
  card, then the signature-type block, then ranked hits from the bottom, with
  the covering test after the other hits and the head last. A covering test
  keeps the code hit it describes, even when adding signature types. The
  fitter removes whole hits and counts them in `results_dropped_by_budget`. Prose
  passages promoted, or bodies marked complete, after that point are left out
  if they would overshoot. A payload that already fits is unchanged. A budget
  below two bytes no longer fails with `2 > 1`: the empty ranking `[]` is the
  smallest answer there is, and it is what every budget that fits no hit
  returns.

- PostgreSQL migrations generated by Prisma now parse schema-qualified
  `ALTER TYPE` and `DROP INDEX` statements and expressions such as
  `EXTRACT(EPOCH FROM now())`. These previously triggered `E_PARSE_ERROR`
  and could make `health` report `unsafe`. The vendored tree-sitter-sql
  v0.3.13 grammar preserves ordinary identifiers such as `object_id`.
  Implicit table aliases named `qualify` work alongside `QUALIFY` window
  filters (#439). Files with syntax errors can recover different declarations.
  Parser identity revision 13 rebuilds cached snapshots.

- A bare `&` in JSX text (`<p>Terms & Privacy</p>`, or `&` between two
  elements) or in a JSX attribute string (`href="/s?q=1&page=2"`) no longer
  makes a valid `.tsx`, `.jsx` or `.js` file an `E_PARSE_ERROR` partial
  failure. TypeScript and Babel read it as text, but the bundled grammars
  accept only a character reference such as `&amp;` there, and only decimal
  references of up to five digits, so `&#128276;` failed too. When a parse has
  errors, each such `&` is replaced by a space at the same offset and the file
  is parsed again; `&` in code (`a & b`, `A & B` types, `{a & b}` inside JSX)
  is left alone, and a file that parses cleanly costs nothing extra. Parser
  identity revision `11` keeps cached records from replaying the old failure.

- A Rust, Scala or Elixir function whose body ends in a bare identifier no
  longer lists that identifier as its caller. In
  `fn target(n: u32) -> u32 { n }`, the body was emitted as a `block` symbol
  named `n`, a kind only HCL should produce, and `neighbors` then reported `n`
  as a caller of `target`. Only HCL blocks are symbols now. `IdentityRevision`
  moves to 9 so cached snapshots rebuild.

- An ignore file whose first bytes are a UTF-8 byte-order mark no longer loses
  its first rule. Git drops exactly one mark at byte zero of an exclude file;
  this did not, so the first pattern of such a `.graphignore`, `.gitignore`,
  `--ignore-file` or `--include-file` was the mark plus the pattern, matched
  nothing, and the path it was written to exclude was indexed with nothing
  reporting it. Windows PowerShell 5.1 writes that mark for `Out-File` and
  `Set-Content -Encoding utf8`. A second mark, or one on a later line, is
  still pattern text.

- `snapshot-query` now names the encoding when its input is a UTF-16 or UTF-32
  file, and says how to produce a readable one, instead of reporting
  `invalid character '\xff' looking for beginning of value`. It also accepts
  one leading UTF-8 byte-order mark, which Windows PowerShell 5.1 writes for
  `Out-File`/`Set-Content -Encoding utf8`; a mark anywhere else is still
  malformed input.

- `query`'s `VERIFY:` block no longer names an ancestor Gradle build for a file in
  a Gradle project directory that build does not own. With `include ':app'` in the
  root settings script and an undeclared `lib/build.gradle`, an edit in `lib/` used
  to be answered with `./gradlew :test --tests …` or `./gradlew test` at the root,
  which runs without compiling `lib/`; it now reports that no command is derivable,
  while a Maven or Node build above the directory is still consulted. A settings
  script that renames the project (`project(':lib').name = 'core'`, `setName`), or
  renames or relocates one of its parent projects, declines the same way instead of
  emitting a project path Gradle does not have. A settings script between the
  wrapper and the project is now recognised as its build root and addressed as
  `./gradlew -p modules :core:test`. When the nearest wrapper sits inside a
  subproject, both filtered and suite commands use that wrapper and select
  the owning build, for example `cd lib && ./gradlew -p .. :lib:test`.
  Repositories whose settings script computes its
  includes get no Gradle command for files in subproject directories, where the
  root suite was offered before.

- Valid Go that the bundled tree-sitter grammar cannot fully parse (Go 1.26's
  `new(expr)`, for example `new(0)`) is no longer reported as an `E_PARSE_ERROR`
  partial failure. When `go/parser` accepts the file, snapshots, search and
  `diff` report a `W_GO_GRAMMAR_GAP` warning naming it instead: it does not
  count against completeness, and its effect says facts inside the construct the
  grammar could not parse may be missing. The downgrade applies only while the
  recovered tree still yields every top-level function, method and type
  `go/parser` finds: a valid file whose recovery lost a declaration keeps its
  counted `E_PARSE_ERROR` partial failure, with the lost names in `detail`. Go
  that `go/parser` rejects keeps `E_PARSE_ERROR`. Records and search caches are versioned so a cached
  `E_PARSE_ERROR` for such a file is not replayed.

- PostgreSQL anonymous `DO` blocks accept a `LANGUAGE` clause before or after
  the dollar-quoted body while retaining static DDL declarations and source
  positions. Constraint recovery no longer corrupts identifiers such as
  `unique_key` and `unique_states` in tables and partial indexes. All 16 pinned
  River migration fixtures now parse without errors. When the DDL inside a
  PL/pgSQL `DO` body is not accepted by the SQL grammar, that block alone is
  masked whole instead of failing the file: its declarations are not indexed
  and no diagnostic is reported for it.

- PostgreSQL dumps whose inline `COPY ... FROM stdin` rows contain a lone
  quote, `$$`, `--` or `/*` no longer fail parsing or hide the statements after
  the block: the rows are treated as data, not SQL. Anonymous `DO` blocks in a
  language other than PL/pgSQL are masked whole, so their comments and strings
  are never indexed as declarations.

- PostgreSQL migrations using `GENERATED BY DEFAULT AS IDENTITY` (including
  sequence options) and named River-style `CHECK` constraints no longer fail
  parsing and disappear from the index. Constraint recovery preserves commas,
  surrounding declarations and source locations; cached snapshots are rebuilt.

- Local checkouts that share a search cache now get their own symbol, test
  and relation IDs from `graph context`, including ancestor results. Running
  `graph index --head` in each checkout also gives direct `graph store` readers
  matching IDs without replacing another checkout's store.

- Partial clones (`--filter=blob:none`, or any repository with a promisor
  remote) are no longer refused outright when the Git that runs in them is
  2.45.1 or newer (or, on an older release line, 2.39.4+, 2.40.2+, 2.41.1+,
  2.42.2+, 2.43.4+ or 2.44.1+).
  `index --head` used to fail on them and every query rebuilt an uncached
  working-tree snapshot; now `index --head`, `query --head`, `impact`,
  `neighbors`, `def`, `context`, `store`, `health` and `snapshot` read the
  committed tree and reuse its cache. Every Git subprocess sets
  `GIT_NO_LAZY_FETCH=1`, which those releases honour for every lazy fetch, so
  the promisor remote is never contacted. What still needs a blob the clone
  lacks fails or degrades instead of fetching it: a missing HEAD file is
  reported as an unreadable file (`E_FILE_READ`); `diff` and `commit` fail
  when rename detection needs a missing blob (for example
  `commit HEAD` on a commit that renames and edits a file); and co-change
  (`FILE_CHANGES_WITH`) relations are omitted when history needs one. On any
  other Git, including 2.45.0, the refusal stays, and its message now says
  lazy fetching cannot be proven disabled for that Git instead of promising a
  fallback that `index --head` does not have.
- Committed-tree commands no longer fail with "malformed HEAD commit/tree
  metadata" in a repository that sets `i18n.logOutputEncoding` to UTF-16.
- Synthetic `kind=tool` symbols are no longer fabricated from a function's body
  text. A function whose comments or string literals said "tool" next to
  "schema", "handler" or "execute" got a second definition of its own name, so
  `def`, `neighbors` and `impact` on that name came back ambiguous (84 such
  symbols across four of our own repositories, one of them a real tool
  handler). Tool boundaries are now decided from the symbol's name and
  signature: a function, method or type whose name pairs "tool" with handle,
  handler, execute, executor, invoke or dispatch, or whose signature takes an
  MCP `CallToolRequest`. Cached snapshots from earlier builds are retired.
- A co-change history read that fails (for example on a partial clone whose
  history needs a missing blob for rename detection) no longer drops every
  `FILE_CHANGES_WITH` relation silently. The snapshot carries a
  `W_COCHANGE_HISTORY_UNAVAILABLE` warning with Git's reason, and `impact`
  reports co-change coupling as unknown instead of "No co-change coupling found".
  The records cache version moves to v23, so an entry an earlier build wrote for
  such a failure, keyed identically but carrying no warning, is rebuilt instead of
  replayed. The search cache version moves to v28 for the same reason: `graph
  store` and `graph context` serve the persisted entry and its sqlite store without
  building, so an earlier build's warning-less entry is retired rather than served.
- On Windows, Git no longer opens a console window that flashes and steals
  focus when entire-graph runs without a console, as a Claude Code status line
  render does.

- A clone made with `core.autocrlf=true`, the Git for Windows default, can now
  pass the checks `CONTRIBUTING.md` asks for. `.gitattributes` pins Go source
  and every script with a `#!` line to LF at checkout. Without it each Go file
  arrived with CRLF and `gofmt -s -l .` listed all 872 of them, and the POSIX
  shell suite (`sh scripts/entire-graph-statusline_test.sh`) died at its second
  line with exit 2. The pin changes checkout only, never committed content, and
  no CI runner could see the problem because all of them check out LF.
- `impact` no longer says "no callers" for a method called only through its
  base type or interface, or for a class called only through its methods. A
  method's callers now include those of every method it overrides or
  implements, marked `through base`, and a type's include those of its
  methods, marked `through member`. A caller reached through a partial hop is
  no longer labelled confirmed. The Rust engine now emits `OVERRIDES` to a
  grandparent's method when the parent does not redeclare it, links calls
  through an interface to its implementations at lower confidence in Java,
  Kotlin, C#, Python and TypeScript (with two or more implementers, not only
  one), and resolves a Java or Kotlin interface default method called on an
  implementing class.

- `risk` names the files the graph could not fully read, once per report and
  whatever the size of the diff, in text under `PARTIAL FAILURES` and in JSON
  as `partial_failures` (capped at ten, with `partial_failures_omitted`). An
  entity carries the "evidence may be incomplete" limitation only when a
  failed file shares its language family or is related to its file; other
  failures are reported as repository-wide instead of qualifying every entity.
  The C++ parser now accepts `typedef Array(void) Array;`, a function-like
  macro in type position, as the C parser does, so tree-sitter's vendored
  `array.h` headers no longer report `E_PARSE_ERROR`. The streamed snapshot
  header marks its empty totals with `totals_in_summary: true`.

- `diff`, `commit`, `checkpoint` and `risk` now report only real changes.
  Comments and the whitespace between tokens no longer produce a signature,
  body or module change in any semantic language: a comment as the first line
  of a function, a comment or blank line between functions, and `fn f(){` to
  `fn f() {` all report nothing, while whitespace inside a string literal still
  counts, and so do comments that tools read (a shebang, Go `//go:build`,
  `// +build` and the cgo preamble, TypeScript `/// <reference>` and `@ts-`
  pragmas). An edit inside a method reports the method only, not its class, so
  `risk` no longer rates the class as a second entity. In languages parsed with
  a bundled grammar, a changed attribute, decorator, annotation or doc comment
  (a Rust `#[inline]` or `///` line on a method used to report nothing) is
  reported as the new change type `decoration_changed`; the tokenizer-keyed
  languages report an annotation edit as `body_changed` and ignore doc
  comments. A file carrying a generated-code marker on a leading
  comment line gets an info warning `W_GENERATED_FILE` in `diff` JSON (the
  persisted payload keeps its frozen shape), `(Language, generated)` in text,
  and `generated` on its `risk` entries. The Rust change worker computes the comparison keys
  from the parse tree, or for languages without a bundled grammar from a
  comment- and string-aware tokenizer; snapshots and symbol IDs are unchanged.

## [0.5.0] - 2026-10-23

### Removed

- The `init-agents` command, renamed to `setup` to match `entire brain setup`.
  The behavior is unchanged: `setup` installs the agent guide and managed
  `AGENTS.md`/`CLAUDE.md` blocks, `--strict` / `--normal` save the guidance
  mode and a bare re-run inherits the saved one, and `--no-claude-hook` skips
  the Claude Code hook. It also now warns up front, before any write, when the
  target repository is nested inside another one and no explicit `--repo` was
  given; a git-tracked home directory does not count as an outer repository.
  Running `init-agents` fails with a pointer to `setup`. `agent-guide` remains
  the read-only preview.

### Added

- `graph store` resolves the current committed-tree search store without building
  it, exposing a versioned read-only SQL projection for Brain code inspection.
  Brain can reuse Graph's database instead of maintaining a second copy.

- Added an experimental SCIP snapshot export, and versioned persisted diff and analyze output with schema-major enforcement, cache-validity binding, and a wire-shape regression freeze.
- Added a `graph health` command with per-source-file health accounting, and made `graph query` the canonical search command with support for trailing free-text queries.
- Added a persistent strict agent guidance mode, with Graph and Brain agent instructions coordinated to stay consistent.
- Added nightly LoCoMo benchmark CI for the entire-graph arm, authenticated via OIDC with no stored credentials.
- `setup` (then `init-agents`) now registers a Claude Code `SubagentStart` hook (`entire graph hook claude-subagent-start`) in the per-user `.claude/settings.local.json`, merged into existing settings and added once, so Explore and Plan subagents, which do not load `CLAUDE.md`, are told to use the graph. `--no-claude-hook` skips it.
- Added a `NOTICES` file to every release archive, covering the third-party parser sources and Go modules statically linked into the binary.

### Changed

- `setup` now renders one settled row per phase (agent instructions, Claude hook) in the Entire CLI style — an outcome glyph, the phase, and what happened — colored at a terminal and plain under a pipe, matching `entire brain setup`.
- `graph diff`, `commit`, and `checkpoint` now reject a subdirectory passed to `--repo` instead of returning root-wide changes that disagree with subdirectory-scoped snapshots.
- `graph query --format agent` with no `--max-context-bytes` now uses the smallest of 4 KiB, 8 KiB or 16 KiB that still shows both the first printed block and the best-ranked result exactly as an unbounded render does, and 24 KiB only when none does. An explicit budget is honoured exactly. Every candidate render keeps the exact-name answer, VERIFY block, declaration rows and session-replay rules of an explicit budget; an exact-identifier query is still rendered at the 24 KiB ceiling.
- Under a binding budget, agent-format search now keeps every ranked location with its rank, name and score, and shares the remaining bytes towards the head of the ranking, passing any share a result cannot use on to the others. The top hit no longer degrades to a bare `path:line *` to fit one more body line.
- Upgraded the Go toolchain to 1.27.
- Improved snapshot, search, and analyze performance and substantially reduced memory allocation, and made `stats` return a fast, single-line answer instead of a full rescan.
- Stats leads with observed follow-up rates and a signed modeled balance; the statusline retains its explicitly unvalidated 1:1 context model. Both retain losses and distinguish unavailable comparisons from zero; legacy JSON fields remain compatible.
- Aligned Graph's trail runners with Brain's and hardened CI with Windows test sharding and safer nightly prerelease publishing.
- Swift now uses vendored tree-sitter-swift 0.7.4 with compatibility fixes for conditional attributes, ownership switches, multiline generic constraints and compiler diagnostics in type bodies. Swift Testing macros (`#expect`/`#require`) and `nonisolated(unsafe)` declarations parse, and three obsolete preprocessing masks are removed. The parser identity revision is bumped to rebuild cached snapshots.

### Fixed

- Stats attributes located paths only to result rows, excludes diagnostic and quoted-source paths, and no longer credits a shared follow-up read as an avoided read.
- Preserved editing-tool read prerequisites and unknown-freshness fallback in every generated guide, with a guard keeping the checked-in activation artifact synchronized with the installer.
- The normal agent guide no longer caps graph use at ONE query: it asks for a Graph call on each locate or relationship question, names `def`, `neighbors` and `impact` for follow-ups, and gives every command with `--head` and a 4 KiB budget. Agents following the old wording ran one uncached query, then switched to grep.
- Corrected search term-rarity weighting to use repository-wide content frequencies when exact counts are available, with inspected-sample fallback when they are not. This can change result ordering without changing symbols or the output schema.
- Corrected transcript exploration classification for quoted commands, pipeline tails and writes; added signed stats model totals while retaining legacy JSON fields. Search `stats.context_block_bytes` now includes file outlines and validates their measured cost and independent cap.
- Scoped generated agent guidance to the observed source view: a complete body does not certify later freshness or dependencies, and unmarked source no longer mandates a duplicate read. Follow-up reads target missing or possibly changed source.
- Certified already-whole search bodies against their exact source without changing the selected JSON spans, and preserved unmarked source excerpts when an agent response cannot fit the complete body and its marker.
- Preserved validated nested repository boundaries in working-tree fallback scans, avoiding duplicate source and search results from untracked nested clones, linked worktrees, and submodules while retaining outer-repository tracked source.
- Classified ambiguous same-file nearest-declaration call guesses as `name_only` with reduced confidence, preserving the ambiguity through C++ out-of-line mapping. This corrects false certainty, not semantic overload selection; fast-profile and argument-forwarding filters now omit these uncertain edges.
- Fixed seven wrong-answer defects in the provider and type scanners and stopped bare type names resolving across language boundaries.
- Fixed language-scanner defect classes across C, C++, F#, and Julia, including declarator-based function naming, data-member and in-class method extraction, module-path and qualifier resolution, a forward-pipe precision bug, and bare-call scoping, and declared the type and data-flow relations all ten supported languages actually emit.
- Julia signatures now end at the declaration header (`function area(c::Circle)::Float64`, `struct Circle <: Shape`, `module Shapes`) instead of carrying the whole definition. `diff`, `commit`, and `checkpoint` now report a body-only edit as `body_changed`, a type named only in a body no longer yields `USES_TYPE`, and a parameter forwarded to a callee now yields `DATA_FLOWS`. `module` symbols in every language no longer receive the `DATA_FLOWS` edges of their member functions. Parser identity revision `5` signals the resulting Julia overload-ID changes; downstream consumers must refresh snapshots and recompute persisted entity deltas. Julia fingerprints and fallback similarity retain body evidence so matching typed headers alone cannot turn unrelated replacements into renames.
- Fixed six defects in default-export extraction, GraphQL fragment spreads, compact snapshots, and command-table search, a nested JS/TS function-expression scoping bug, and a prose-query ranking miss in search.
- Fixed nine CLI and gitutil navigation defects that previously answered wrongly instead of not answering at all, and stopped `explain` buffering its input.
- Fixed parameter-clause parsing to read every clause, let `--force` reach derived snapshots, and fixed the compact-tree walker to list only regular files.
- Fixed verification and search to stop advertising commands that cannot run, and stopped reporting a failed verification as a pass.
- Fixed opt-in agent session replay to respect the current output byte budget, including attribution and terminal escaping; oversized stored responses now yield a fresh bounded search instead of an over-budget echo.
- Fixed pipeline workers to observe shared context correctly, closed a map-race condition, and fixed the semantic diff to report pure file renames instead of hiding them.
- Fixed the doctor handshake, git-metadata error reporting, and repository agent activation so failures explain themselves and activation survives initializers.
- Fixed statusline to prefer the managed install over a stray developer build, and fixed the LoCoMo benchmark reproduction kit to run off the author's machine with stronger scoring and redaction guards.
- Fixed the worktree-snapshot warning to stop blaming a `--worktree` flag nobody passed — worktree mode is the default for the interactive query family — and named `--head` as the cacheable, committed-tree alternative.

### Security

- Confined worktree reads, cache writes, `init-agents` writes, and report and baseline writes to the repository or cache root, and closed an outside-path TOCTOU along with platform-specific alias-resolver rules.
- Refused to write through hard-linked targets and stopped indexing a git directory whatever its name or depth.
- Classified symlinked tree entries instead of parsing their contents.
- Bounded resource use against untrusted repository input by capping AST walk recursion, root ignore-file size and rule count, git blob read sizes, and instruction-file reads, and guarded cache-key ignore-file reads against non-regular files.
- Rejected option-shaped git revisions and refs before they reached git's argv or fetch, and escaped terminal control bytes in fatal error reports.
- Excluded credential stores such as `.env` and `.npmrc` from every graph corpus.
- Surfaced repository-controlled ignore exclusions in search instead of silently hiding matches, stopped a repository's own exclusions from vanishing silently, and honored `.graphignore` and secret-redaction rules in semantic diff output.
- Quarantined record-shaped lines found inside quoted source to block a payload and record-forgery vector.

### Documentation

- Rewrote README launch copy with a new Setup section and a LoCoMo benchmark summary, and qualified the supermemory and cmm LoCoMo comparison rows wherever they appear.
- Documented the direct release-archive download path, the Go and cgo prerequisites for building from source, and added contributor guidance.
- Updated the graphify link and version references in the README.
- Documented adopting the session before committing from a scratch worktree.

[0.5.0]: https://github.com/entireio/entire-graph/compare/v0.4.0...HEAD
