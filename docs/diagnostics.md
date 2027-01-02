# Diagnostic codes

Every warning and partial failure Entire Graph reports carries a `code`. Codes
starting with `E_` are partial failures: part of the graph is missing or
partial. Codes starting with `W_` are warnings about how an answer was produced.
They appear in snapshot headers and summaries, in `query`, `index`, `health`,
`def`, `explain`, `neighbors` and `impact` responses, and in the `warnings` of
`diff`, `commit`, `checkpoint` and `risk`.

The Scope column is the `effect_scope` a record with that code gets when it
names a file (see [snapshot format](snapshot-format.md#diagnostic-effect-scope-schema-16)).
`file` confines the loss to the named file. `snapshot` puts no file bound on
it; a `file` code on a record that names no file is also `snapshot`.

This is the complete list. `TestDiagnosticCodeListMatchesSource` in
`internal/cli` fails when a code in the Go or Rust source is missing here, when
this page lists a code no source emits, or when a Scope cell disagrees with
`effect_scope`.

## Partial failures

| Code | Scope | Meaning |
| --- | --- | --- |
| `E_ANALYSIS_BUDGET_EXCEEDED` | `snapshot` | The snapshot stopped before it finished: its records are valid, but anything after the stop is missing. No cache stores such a snapshot. |
| `E_BINARY` | `file` | Binary content under a source extension. The inventory retains the file and skips parsing. |
| `E_FACTS_LIMIT_EXCEEDED` | `snapshot` | The opt-in Rust engine could not fit a file, symbol or interned name in its 32-bit index. It skipped relation resolution for the entire snapshot. |
| `E_FILE_READ` | `file` | A listed file could not be read and has no symbols. In `diff`, a changed side that could not be read. |
| `E_FILE_TOO_LARGE` | `file` | The file is over the per-file parser cap (4 MiB by default, set with `ENTIRE_GRAPH_MAX_PARSE_BYTES`) and has a file record but no symbols. An intentional skip that does not lower completeness. |
| `E_GO_ROUTE_BUDGET_EXCEEDED` | `file` | The Go route walk ran out of its work budget, so the file's route registrations are missing. |
| `E_GO_SIGNATURE_BUDGET_EXCEEDED` | `file` | Go signature comparison went over its budget, so inferred interface-implementation calls are missing for the file. |
| `E_LARAVEL_ROUTE_NOT_DERIVED` | `file` | Laravel routes are missing for an unresolved group, an unreadable or ambiguous include, or an include traversal that reached its limit. |
| `E_MINIFIED` | `file` | The file looks minified and is not parsed. An intentional skip, counted as `minified` in `skipped_paths`. |
| `E_NO_GIT_HEAD` | `snapshot` | No HEAD tree was available, so the snapshot was read from the working tree. |
| `E_PARSE_BUDGET` | `file` | The primary native parse exceeded the file deadline. |
| `E_PARSE_CRASH` | `file` | The parser process terminated during this file. The detail includes the exit status or signal. |
| `E_PARSE_DEPTH_EXCEEDED` | `file` | The syntax walk reached its nesting limit, so deeper declarations and calls are missing. |
| `E_PARSE_ERROR` | `file` | The file did not parse cleanly, so some of its symbols and relations may be missing. |
| `E_PROTO_TYPE_BUDGET_EXCEEDED` | `file` | Protocol Buffers type resolution skipped a type name, scope or reference over 1024 bytes, or a reference nested over 32 scopes deep, which then has no type relation, or ran out of a work budget (references times symbols over 50 million, or an import walk over 4096 files), and then the file has no field or rpc type relations. Reported once per file. Its imports are still reported. |
| `E_PARSE_MEMORY` | `file` | The native parser hit its memory limit. |
| `E_PARSE_TIMEOUT` | `file` | A time-limited parse or secondary scan did not finish. Secondary timeouts retain available declarations. File diagnostics survive cache hits. |
| `E_PARSE_WORKER` | `file` | The host could not start or communicate with a parser worker. An optional scan without a file path reports this at snapshot scope. The snapshot is not cached. |
| `E_TEMPLATE` | `file` | A YAML template, such as a Helm chart template: the file does not parse, but does once its `{{ }}` actions are blanked out (a GitHub Actions `${{ }}` is not an action). It has a file record but no symbols. An intentional skip, counted as `template` in `skipped_paths`. Any other parse error stays `E_PARSE_ERROR`, and a file that parses is read without naming anything after an expression. |
| `E_REPO_IGNORE_COUNT_INCOMPLETE` | `snapshot` | The tree the repository's ignore rules excluded was larger than the bounded count, so the `repo_ignored` count is a lower bound. |
| `E_REPO_IGNORE_GIT_UNAVAILABLE` | `snapshot` | Git could not list the checkout, so the ignore rules were applied by a filesystem walk and tracked files they removed are not counted. |
| `E_REPO_IGNORE_UNREADABLE` | `snapshot` | Counting an excluded tree met something unreadable, so the `repo_ignored` count is a lower bound and names the paths responsible. |
| `E_RUBY_SELF_CLASS_UNBOUND` | `snapshot` | A Ruby file, the one its detail names, was not read in full (skipped, not UTF-8, a syntax error or a parse over its time budget) while another has a `self.class` call, so no Ruby `self.class` call in the repository gets an edge. Reported once per run. |
| `E_TSCONFIG_PARSE` | `snapshot` | A `tsconfig.json` or `jsconfig.json` could not be parsed, so its path aliases are not used for resolution. |
| `E_TSCONFIG_PATTERN_LIMIT` | `snapshot` | A tsconfig has more include or exclude patterns, or longer ones, than the limit; the rest were skipped, so file membership may be wrong. |
| `E_UNSUPPORTED_DIALECT` | `file` | A SQL file whose dialect is known but not supported yet does not parse cleanly. The detail names the dialect and where parsing failed. The file keeps its record and whatever could be read, so some of its symbols and relations may be missing. An intentional skip, counted as `dialect` in `skipped_paths`. Only an engine route that detects dialects reports it; elsewhere such a file is an `E_PARSE_ERROR`. |
| `E_UNSUPPORTED_ENCODING` | `file` | The file's bytes contradict its byte-order mark, so it has a file record and no symbols. |
| `E_UNSUPPORTED_LANGUAGE` | `file` | No parser exists for the file's language, or for an inline Vue script language, so its symbols are not extracted. |

## Warnings

| Code | Scope | Meaning |
| --- | --- | --- |
| `W_ANALYSIS_BUDGET_EXCEEDED` | `file` | `diff` ran out of time. With a path, that changed file was not analysed; without one, the dependents scan stopped early and counts may be low. |
| `W_CACHE_ENTRY_REBUILT` | `snapshot` | A cache entry was unreadable and the snapshot was rebuilt. The answer is complete. |
| `W_CHANGED_NOT_ANALYZED` | `file` | A changed file `diff` does not analyse, listed under "Changed, not analysed". Past 200 files one record counts the rest. |
| `W_COCHANGE_HISTORY_UNAVAILABLE` | `snapshot` | Git history could not be read, so there are no co-change edges: an empty co-change answer means unknown. |
| `W_DEPENDENTS_PREFILTER_FAILED` | `snapshot` | The `git grep` prefilter of the `diff` dependents scan failed, so every file was scanned. Counts are unaffected. |
| `W_FILE_LIMIT` | `snapshot` | The file listing exceeded the file limit (200,000; `ENTIRE_GRAPH_MAX_FILES` overrides it) and was cut in sorted path order. |
| `W_GENERATED_FILE` | `file` | A changed file carries a generated-code marker. Its `diff` entries are labelled `generated`. |
| `W_GITDIR_POINTER_READ_BUDGET` | `snapshot` | The read budget for `.git` pointer files ran out, so excluding nested Git directories errs toward excluding more. |
| `W_GITDIR_POINTER_UNREADABLE` | `snapshot` | Some `.git` pointer files or links could not be inspected, so directories that look like Git directories may be excluded. |
| `W_GITDIR_SWEEP_BUDGET` | `snapshot` | The sweep for nested Git directories ran out of its directory budget, so the exclusion is wider than a finished sweep's. |
| `W_GITDIR_SWEEP_CANCELLED` | `snapshot` | As `W_GITDIR_SWEEP_BUDGET`, but the command was cancelled during the sweep. |
| `W_GITDIR_SWEEP_UNREADABLE_DIRECTORY` | `snapshot` | The sweep for nested Git directories refused a directory (a link, mount or unreadable directory) instead of following it. |
| `W_GIT_WORKTREE_FALLBACK` | `snapshot` | Git could not list the working tree, so a filesystem walk was used; files only Git rules exclude may be present. |
| `W_GO_GRAMMAR_GAP` | `file` | The bundled Go grammar failed on valid Go, so facts inside that construct may be missing. Does not lower completeness. |
| `W_HEAD_DRIFT_UNCHECKED` | `snapshot` | A `--head` answer stopped comparing files with the working tree at its limit; the warning counts the unchecked files. |
| `W_HEAD_WORKTREE_DIFFERS` | `file` | A `--head` answer shows the committed version of a file that differs in the working tree. |
| `W_INDEX_POLICY_CHANGED` | `snapshot` | An ignore or include policy file changed in the compared range, so unchanged files may have entered or left the graph. |
| `W_INVENTORY_MENTIONS_UNMODELLED` | `snapshot` | A JavaScript, TypeScript or Vue symbol is mentioned in a source without full call coverage, so callers there may be missing. |
| `W_JAVA_METHOD_REFERENCES_NOT_READ` | `snapshot` | This profile omits Java method references. Run again with `--profile full`. |
| `W_MERGED_BRANCH_FALLBACK` | `snapshot` | The head was already merged into the base, so it was compared with its merge base against the merge's first parent. |
| `W_MERGE_BASE_COMPARISON` | `snapshot` | `A...B` or `--merge-base` compared the head with the merge base, not the base's tip. |
| `W_MOVE_AMBIGUOUS` | `snapshot` | A moved entity had several equally similar destinations, so it is reported as a removal and an addition. |
| `W_M_LANGUAGE_FALLBACK` | `snapshot` | The companion could not decide the language of `.m` files for the repository, so every `.m` file is read as Objective-C. |
| `W_NEWER_SCHEMA_MINOR` | `snapshot` | The artifact was written with a newer schema minor; fields this build does not know were ignored. |
| `W_PATH_FILTER_NO_MATCH` | `snapshot` | A `diff` path filter matched no changed file the graph indexes. |
| `W_QUOTED_SOURCE_REWRITTEN` | `file` | Quoted source from the file was rewritten for display (credentials masked, control characters neutralised); read the file before using it as an edit anchor. |
| `W_REPO_IGNORED_SOURCE` | `snapshot` | The repository's own ignore rules excluded files Git lists; `repo_ignored` gives the count, rules and example paths. |
| `W_SEARCH_STORE_UNAVAILABLE` | `snapshot` | The search store could not be written. The command succeeded; lookups load the full snapshot instead. |
| `W_SKIP_REPORT_UNAVAILABLE` | `snapshot` | `index` or `health` could not list the skipped-paths report, so `skipped_paths` may be incomplete. |
| `W_SNAPSHOT_NOT_CACHED` | `snapshot` | `index` built a snapshot with a transient failure such as `E_PARSE_WORKER` and did not cache it. |
| `W_SQL_CONTEXT_UNAVAILABLE` | `snapshot` | The companion could not decide what the neighbours of the SQL files in a diff or a focused query say about them, so each is read on its own. A file that does not show its dialect, or a dbt model without a tag, can differ from a full snapshot. |
| `W_SWIFT_CALLERS_MAY_BE_MISSING` | `snapshot` | The Swift caller list is empty. Check the source for calls that Graph could not resolve. |
| `W_UNDECODED_SOURCE` | `file` | The file is neither UTF-8 nor a decodable encoding and was parsed as is; ASCII identifiers survive, other text may not. |
| `W_UNSUPPORTED_FILE` | `file` | A changed file has no parser or no content (such as a submodule), so `diff` does not analyse its changes. |
| `W_UNUSED_SCAN_INCOMPLETE` | `snapshot` | `unused` could not search some files for names, so a definition it lists as unused may be named there. |
| `W_VALUE_REFERENCES_UNMODELLED` | `snapshot` | Caller lists for a Go function or method leave out value references (assigned, passed or stored); check the suggested `grep` hits. |
| `W_WALK_MOUNT_SKIPPED` | `snapshot` | A directory that is a mount point was not read, so source under it is absent. |
| `W_WALK_UNREADABLE_DIRECTORY` | `snapshot` | The filesystem walk could not read some directories, so source under them is missing. |
| `W_WALK_UNREADABLE_IGNORE_POLICY` | `snapshot` | A nonregular or unreadable ignore file was skipped, or a pattern failed to compile. A skipped pattern leaves other rules active. Its warning names the policy file and up to eight line numbers, with a count of further failures. A directory whose policy exceeds the walk limits is omitted. |
| `W_WALK_UNREADABLE_MANIFEST` | `snapshot` | The walk skipped a named manifest that was unreadable or nonregular. Import resolution may be incomplete. |
| `W_WORKTREE_SNAPSHOT` | `snapshot` | The snapshot was read from the working tree and is not cached; use `--head` for the cached committed tree. |
