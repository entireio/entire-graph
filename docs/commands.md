# Command reference

Day to day, Entire Graph is driven by a coding agent following the guide that
`setup` installs. The commands below are the same surface used directly
for manual inspection, debugging a result the agent acted on, or scripting.
`entire graph help` lists every public command for your installed version, and
`entire graph <command> --help` is authoritative for flags; this page groups
the commands by task and records the defaults that matter most. Every command
`help` lists has one row in a table below; `TestCommandReferenceMatchesHelp`
in `internal/cli` fails when the two differ. Warning and failure codes are
listed in [diagnostic codes](diagnostics.md).

Pass `--repo .` (or a path) when running outside an Entire session. Range
commands (`diff`, `analyze`, `commit`, `checkpoint`, `relation-diff`, and `risk`)
require `--repo` to name the checkout root: subdirectories are rejected with
exit 1 before any snapshot is built. Run from inside a subdirectory with no
`--repo` to analyze the whole checkout with root-relative paths.

`--repo`, or `ENTIRE_REPO_ROOT` when `--repo` is not given, must be
confirmed to be a directory; it need not be a Git checkout. A path that
cannot be, for any reason (missing, a file, a symlink loop, too long, below a
parent that cannot be searched), fails every command with
`<path>: no such directory` and exit 1 before any repository work. A path
whose components redirect off its volume (on Windows, a junction or symlink
to a network share) is refused by the Git metadata guard instead, with its
own message and without following the redirect. Both hold for `cache prune`,
and for `stats` with `--transcript` or `--sessions-dir`. Flag errors are
still reported first, and a `query` answered from a pre-delivered payload
(`ENTIRE_GRAPH_PRESEARCH`) never reads the repository. `doctor` reports the
failure as `repo_error` and a problem, and exits non-zero.

Flags accept `--flag value` or `--flag=value` and may come in any order with
positional arguments. A flag that takes one value may be given once; only
flags documented as repeatable, such as `--ignore-file`, may repeat.
Written without `=`, a value flag never takes a next token that starts with
`--` as its value: `cache prune --repo --dry-run` fails with
`cache prune --repo requires a value; use --repo=<value>` and exit 1 before the
command does anything, as does a value flag given last. Use the `=` form for a value
that starts with `--`. Free-text flags (`--query`, `--task`,
`--verify-prefix`, `--verify-prefix-status`) take any next token; `doctor
--assert` is not one of them, since its value is a command line that starts
with a command word. A lone `--`
is still a value (`diff --repo --` names a directory called `--`), and values
that start with one dash, such as `-` for standard input or a negative
number, are kept. `cache prune`, `store`, `context`, `setup`, `agent-guide`
and `setup install` also accept `-flag`, under the same rule, and there a
next `-x` or `-x=...` is refused too when `x` is one of the command's own
flags, such as `cache prune --repo -dry-run`. A path or
duration flag such as `--repo`, `--cache-dir`, `--output`, `--report`,
`--since` or `--older-than` refuses an empty value (`--repo=`) with
`<command> --repo requires a non-empty value` instead of reading it as not
given.
Every command that reads a repository's graph (`query`, `neighbors`, `impact`,
`def`, `explain`, `file`, `path`, `entry-points`, `unused`, `cycles`, `check-imports`, `symbols`,
`edges`, `snapshot`, `index`, `context`, `store`, `health`, `diff`, `commit`,
`checkpoint`, `relation-diff` and `risk`) takes the same repeatable
`--ignore-file` and `--include-file` inputs, so a command reads the index that
was built with the same policy.
`--format json` selects JSON output on every command that has it, and
`--json` is accepted as the same thing.

## Set the per-file parser limit

Set `ENTIRE_GRAPH_MAX_PARSE_BYTES` to a positive decimal byte count up to
2,147,483,647. An empty or unset value uses 4 MiB (4,194,304 bytes). A file
exactly at the limit can be parsed. A larger source keeps its file record
and reports `E_FILE_TOO_LARGE` without contributing symbols. Raising the
limit can increase memory use.

For example, to index files up to 8 MiB and reuse that index for a lookup,
run both commands with the same limit.

```sh
ENTIRE_GRAPH_MAX_PARSE_BYTES=8388608 entire graph index --repo . --head
ENTIRE_GRAPH_MAX_PARSE_BYTES=8388608 entire graph def --repo . --head Render
```

The limit applies to `snapshot`, `symbols`, `edges`, `index`, `health`, `query`
(`search`), graph lookups, `relation-diff` and the graph used by `risk`.
`store`, `context` and the status line look for the matching index.
Changing the limit selects a separate cache and query replay policy.
The change readers in `diff`, `analyze`, `commit`, `checkpoint` and `risk`
retain their own 4 MiB bound.

## Map a custom extension to a language

Set `ENTIRE_GRAPH_EXTENSION_ALIASES` to parse an unfamiliar suffix with an
existing language. To index `service.pycustom` as Python and look up a
function defined in that file, use the same setting for both commands.

```sh
ENTIRE_GRAPH_EXTENSION_ALIASES=.pycustom=Python entire graph index --repo . --head
ENTIRE_GRAPH_EXTENSION_ALIASES=.pycustom=Python entire graph def --repo . --head HandleRequest
```

Separate multiple mappings with commas, as in `.pycustom=Python,.localgo=Go`.
Use one dot followed by ASCII letters, digits, `_`, `+` or `-`, and a semantic
language name from `entire graph capabilities --json` for the selected engine.
Names and extensions ignore case. Graph uses the selected language to
scan imports and resolve them against local files. For example, a
`.localts=TypeScript` file can import `./helper` from `helper.ts`. The
original paths stay in the graph. Built-in files take precedence over
custom suffixes in extensionless Python and JavaScript module lookups.
Built-in filenames keep their usual routing. Repeated or built-in extensions,
unknown languages and malformed mappings fail with exit 1 on commands
that use the mapping. With an invalid mapping, `statusline` omits the
index size and still shows transcript information. `stats` ignores aliases.

An empty or unset value uses the built-in rules. Changing a mapping selects
separate cached results. Reordering the same mappings reuses the cache.

## Read text from a file or stdin

Use a file to keep quotes, backticks and `$()` out of the shell's argument
parsing. Each of these flags also accepts `-` to read standard input. Paths
are relative to the working directory where you run the command.

```sh
entire graph query --repo . --query-file task.txt
entire graph context --repo . --task-file - < task.txt
entire graph explain --repo . --input-file build.log --no-echo
```

For `query`, supply exactly one of `--query-file`, `--query` or a positional
query. For `context`, use either `--task-file` or `--task`. Both commands
read the entire file or pipe as one task, including embedded newlines.
They reject blank input and tasks over 1 MiB before or after decoding.
An interrupt cancels a task even while its stdin pipe is still open.

When a command needs stdin and finds a terminal, it explains how to supply
input and exits before reading. This also applies to `statusline` and
`hook claude-subagent-start`, which expect JSON on stdin. Pipe the input or
redirect a file, even when stdout goes to another command.

All three commands accept UTF-8 and byte-order-marked UTF-16. They decode
marked input for task ranking and diagnostic lookup.

`explain` still reads stdin by default. It echoes the original bytes,
including the byte order mark, before the declarations. If a nonempty
log lacks a final line feed, `explain` appends one in the log's encoding,
preserving UTF-16 byte order. Use `--no-echo` for declarations alone.
The task size limit does not apply to logs.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | The command succeeded. This includes `cycles` finding no cycles, `unused` finding nothing and `check-imports` finding no forbidden imports. |
| 1 | Error: bad arguments (an unknown `--relation` type among them), no repository, no commits, a failed build. |
| 2 | No match: `query` returned no results, or `def`, `neighbors` or `impact` found no exact match for the name. Fuzzy candidates are still printed. `file` found no indexed file, `path` no symbol or no recorded path, and `entry-points` no entry point. A `check-imports` path matched no indexed file in a complete inventory. |
| 3 | Ambiguous: the name matched more than one definition. All of them are printed with the selector that narrows to one. |
| 4 | Incomplete: `index --strict` or `health --strict` found a file that failed to analyze, or health other than `ok`. The partial graph is still cached and reported. For `check-imports` the inventory or relevant import coverage was incomplete. |
| 5 | Threshold exceeded: `risk --fail-on` or `risk --max-dependents` judged the change above the gate, or `check-imports` found a forbidden import. The whole report is still written. |
| 6 | The configured memory limit was exceeded. Discard any partial output. |
| 130 | Interrupted (128 plus the signal number for other signals). |

Codes 2 to 5 are reported after the full answer, in every format, with a
one-line reason on stderr.

### Command memory limit

Set `ENTIRE_GRAPH_MEMORY_LIMIT_BYTES` to a positive decimal byte count up to
`9223372036854775807`. For example, `ENTIRE_GRAPH_MEMORY_LIMIT_BYTES=1073741824 entire graph index`
sets a 1 GiB budget. An unset or empty value leaves the existing adaptive
memory controller unchanged. Invalid values exit 1.

The limit applies to CLI commands that start the memory controller, including
indexing, graph lookups, exports, diffs, risk and stats. Help and version
remain available even with a very small limit. The CLI samples its resident
memory plus that of active Rust companions and their parser processes on
Linux and macOS with cgo.
Shared pages can count in more than one process. Where resident size is
unavailable the host uses Go-managed memory and unreadable children are
excluded. Git processes are outside the budget.

The CLI checks before work, periodically during work and on successful
return. A sample over the limit cancels the command with exit 6. Short
spikes can escape sampling and an OS kill retains its usual signal status.
This limit does not change `GOMEMLIMIT` or per-file parsing policy.

### How a name is matched

`def`, `neighbors`, `impact` and `explain` match a name against each
definition's name and qualified name, in either Unicode normal form and
regardless of case. When several definitions match, the closest spelling
wins: a name typed in exact case selects that definition over one that
differs only in case (`Parser` is the class, `parser` the function), and
case variants match only when no definition has the exact spelling.

For `def`, `neighbors` and `impact`, a match that needs case folding
shows a case-insensitive notice, sets `fuzzy_match_kind` to
`case-insensitive` in JSON and exits 2. When only the owner differs in
case, the member's own spelling breaks ties. Given `Store.Record` and
`Store.record`, `store.record` selects the latter with a notice.
`Store.Record` selects the former without a notice.

A name typed without accents also matches a definition whose Latin letters
carry them, but only when nothing matches by case alone.
`IMPOT` finds `impôt` with a case-insensitive notice, while `impot`
needs only accent folding and gets no notice. A typed accent is kept
(`cafè` is not `café`). A Markdown heading
named like a code definition yields to it, so `render_page` is the function
rather than the README section; a name only headings carry still finds
them. A dotted module path that names no definition, such as
`pkg.util.strings`, lists the top-level definitions of the file it names
(`pkg/util/strings.py`), and `pkg.util.strings.slugify` the definition in
that file; both are fuzzy answers and exit 2.

PHP and C++ declarations keep their short name and carry a dotted
namespace path in `qualified_name`. For example, two `Invoice` classes
under different namespaces are separate matches. `def Invoice` reports
the ambiguity (exit 3). Select one with its dotted path or a native
spelling such as `def 'Shop\Billing\Invoice'` or `def 'billing::Invoice'`.
A leading backslash selects the PHP global scope. A leading `::`
does the same for C++. Each namespace declaration lists its own direct
members. If a namespace reopens in the same file or in another file,
`def` lists the separate declarations and exits 3. Use `--file` or
`--line` to select a block.

`query` reads words in any script. A run of Chinese, Japanese or Korean
letters is also split into overlapping two-letter segments, so a sentence
finds a function whose name it contains. Text is matched without its
accents, so `impot` finds `impôt`. A one-letter query (`f`) is accepted. A
query that names a file (`billing.py`) or a module by dotted path ranks that
file's regions first. A name typed in exact case, as the whole query or in
identifier shape, ranks above definitions that differ from it in case alone;
a prose word decides nothing by case, and a field is not raised over a
function by its spelling. An exact name also stays above a neighbouring
definition that matches no query term. `context --task` reads the task and
applies these rules through the same code as `query`, and ranks a code symbol
above a Markdown heading of the same name.

## Set up

| Command | What it does |
| --- | --- |
| `setup` | Standard setup writes the shared guide and managed blocks in `AGENTS.md` and `CLAUDE.md`, registers a Claude Code `SubagentStart` hook by default and offers an optional status line. `setup detect` checks for Codex on `PATH`. [`setup install codex` and `setup uninstall codex`](agents.md#codex) manage only `AGENTS.md` and `.entire/agent-guide.md`. Preview either action with `--dry-run`. |
| `agent-guide` | Prints the operating guide `setup` installs, for inspection or piping elsewhere. |
| `index` | Prewarms one committed-tree cache variant before a batch of `--head` queries. Defaults to `--profile full`; see the [operations cache guide](operations.md#cache). `--strict` exits 4 on any structural failure, after caching the partial graph. |
| `capabilities` | Reports semantic vs inventory-only languages, relation types, profiles, and features as JSON, plus `identity_revisions`: the core identity revision and each language's own, from which `identity_revision` is derived. Feature-detect with this before relying on a relation family. |

## Inspect

These five form the interactive query family. They read the **working tree by
default**; `--head` switches to the committed tree.

| Command | What it does |
| --- | --- |
| `query` | Ranked source regions for a plain-language query. Defaults to `--format json --profile fast`. The installed guide requests `--profile full --head --format agent --max-context-bytes 4096`, which matches the profile and tree that `index` warms. See [search results](search.md) for all formats. |
| `def` | Declarations, fields, and methods for one or more names. Defaults to text. |
| `explain` | Resolves symbols named by a failing build or test into definitions and context. |
| `neighbors` | Direct relations of one symbol (`--relation`, `--direction`, `--depth 1\|2`). Ambiguous names return a definition list; disambiguate with `--file`. |
| `impact` | By default, two hops of callers plus callees, types, readers of a constant, data flows, co-change and siblings, and the files that import the symbol when any do. Use `--depth N` above two or `--depth all` for [dependency paths and tests](#dependency-paths-and-tests). |

Use `--in <dir>` with `query` or `neighbors` to search one directory and its
descendants. The directory is relative to `--repo`. Paths in the answer
remain relative to that same root. For example, `--in api` includes
`api/worker/nest.py` and excludes `api-old/legacy.py`.

```sh
entire graph query --repo . --in internal/cli --top-k 3 "parse arguments"
entire graph neighbors --repo . --in internal/cli --symbol parseNeighborFlags --direction in
```

`query` limits the search corpus before selecting files and ranking results.
`neighbors` limits both the matching definitions and the endpoints of
recorded relations before disambiguation, limits and two-hop paths. Keep
`--file` relative to the repository root. Omit `--in` to follow relations
across the directory boundary. The JSON response keeps repository-wide
diagnostics. `completeness_scope` still classifies them by the language of
the matching definitions.

Both commands check the selected view after ignore rules. A directory
with no indexed files, including a missing directory or a file passed as
a directory, gives an error (exit 1). A valid directory with no matching
result or definition gives the usual miss (exit 2). Use `--in .` for the
whole repository. Absolute paths and paths that escape the root are invalid.

A name that belongs to one Python function, method or class and also to Python
fields selects that definition in `def`, `neighbors`, `impact` and `path`. A
bare `<file>:<line>` address inside a Python method selects the method, also
where the line assigns a field (`self.owner = owner`); on a line of a class
body it selects the field declared there. The answer names the fields it left
aside, in JSON as `other_fields` (at most five) and `other_fields_total`, and
in `path` separately for each end, as `from_other_fields`, `to_other_fields`
and their totals. A qualified name such as `Option.flag_value` selects a
field, as does `--kind field` in the first three. In other languages such a
name stays ambiguous.

`neighbors` and `impact` accept `--symbol` more than once. Each name is
answered as its own lookup, in order: JSON as one object per line, text under
a `== name ==` header. `--max-context-bytes` is shared evenly, and the exit
status is the first miss, else the first ambiguous name. JSON answers from
`def`, `neighbors`, `impact` and the lookups below carry `next_steps`:
follow-up commands derived from the answer, each with its argument vector
(`args`), a POSIX shell spelling (`command`, omitted where no safe one exists)
and the reason.

### Whole-graph lookups

These read the full graph of the working tree by default, or the committed
tree with `--head`, through the same cache as `neighbors`. Each takes
`--format text|json` (default text), `--profile`, `--cache-dir`, `--no-cache`
and the policy files. `file`, `entry-points` and `unused` accept `--limit`, and
`path` accepts `--max-depth`. `unused`, `cycles` and `check-imports` require
`--profile full` (the default).

| Command | What it does |
| --- | --- |
| `file <path>...` | What a file defines (with nesting), what it imports (internal targets first, with resolution and confidence), and which files import it. A unique path suffix names a file. Exit 2 when no indexed file matches. |
| `path --from A --to B` | The shortest recorded path between two symbols over the call family, or `--relation` types, with each hop's relation, confidence and call line. Reports a reverse path when only `B` reaches `A`. `--undirected` crosses relations either way and breaks ties in favor of a path entirely inside the repository. If every shortest path crosses an external symbol, text labels the external symbol and JSON sets `via_external` to `true`. Exit 2 when no path is recorded within `--max-depth` (default 8). |
| `entry-points` | Routes (`HANDLES_ROUTE`, `HANDLES_GRPC`, `HANDLES_GRAPHQL`, `HANDLES_TRPC`, and file-based routes such as Next.js `src/app/**/route.ts`) with their handlers, tools (`HANDLES_TOOL` and tool symbols), functions and methods named `main`, and jobs (CI workflow jobs, Kubernetes `Job` and `CronJob` resources). `--kind` selects kinds. Exit 2 when none is recorded. |
| `unused` | Functions, methods and types that no recorded relation uses and whose name is written nowhere else. `--status` lists the ones that could still be used, `--in DIR` limits what is judged. See [Find unused code](#find-unused-code). |
| `cycles` | File import cycles, grouped by strongly connected component. `--condensed` shows every component and highlights pairs joined by a single edge. |
| `check-imports --from PATH --forbid-import PATH` | Check one direct import rule. Report each violating file pair once and exit 5 if any are found. |

#### Find unused code

`entire graph unused --repo .` lists definitions to consider deleting. Static
relations miss some calls, so a missing caller is not enough to be listed. The
command also searches the repository's text files for the name, leaving out
documentation and lines the parser identifies as comments. A line inside a
multiline string still counts, even if it starts with a comment marker. When
the parser cannot identify comments, the search counts all matching text.
Each definition without a recorded use gets one status:

| Status | Meaning |
| --- | --- |
| `unused` | No use found: no recorded use, and the name is written nowhere else. Listed by default. |
| `test-only` | Only test code uses or names it. |
| `exported` | Unused here, but code outside the repository can use it: a public definition in Java or C#, a non-`static` C function, a Go name importable from another module and any exported Go method, a `pub` item of a Rust library crate, an `export` in JavaScript or TypeScript, a public name in a Python package that declares a build. |
| `mentioned` | No recorded use, but the name is written elsewhere. The answer gives the first place in an indexed file, or a `reason` when the name is only in a file outside the index or only a fragment of it, such as `"visit_"`, is written out. Often another symbol of the same name, sometimes a call the graph missed. |
| `implicit` | No recorded use, but something may call it without naming it: a decorator or attribute, an override, a trait implementation, a base type that may register or call it, a member of an object literal, a name a language or common library calls by convention, such as `toString`, or, in C, an attribute or macro in the declaration. |

JavaScript and TypeScript evaluate the base expression when defining a
class. For example, `class Boot extends install() {}` calls `install()` even
if nobody creates a `Boot`. A base expression that may run code, a decorator,
a static block, or a potentially executable static initializer or computed
member name makes the class `implicit`. Instance field values wait for
construction. Method defaults and bodies wait for a call. Type arguments
and `implements` clauses do not run.

TypeScript also evaluates ordinary enum initializers when the module loads.
A call or property read in an initializer can make the enum `implicit`.
Literal members, simple flag arithmetic and `const enum` declarations alone
do not trigger this check.

Python evaluates defaults when it defines a function, even at module level.
For example, importing a module runs `load()` in `def start(x=load()): ...`,
so the function is `implicit`. Python also runs class bodies at definition
time. A call in a class assignment, a nested class or a method default can
make the enclosing class `implicit` too. Function and lambda bodies are
deferred, but their defaults are checked. Decorator arguments are checked
even for familiar decorators such as `@lru_cache(maxsize=load())`.

The check is conservative. It treats operations it cannot prove inert as
potentially executable, including negative literals (`-1`), attribute reads
(`Color.RED`), dotted bases (`pkg.Base`) and annotations such as `list[str]`
or `int | None`, even when annotations are deferred. These can make an
otherwise unused definition `implicit`.

`--status exported,mentioned` picks statuses and `--status all` lists every
one. The default answer counts what it leaves out. In JSON, `by_status` has
all counts, `mention` the place, and `reason` why a definition is `implicit`
or `mentioned` without a place.

C, C#, Go, Java, JavaScript, Python, Rust and TypeScript are checked, outside
test code. Definitions in other languages are counted in `not_checked`, as are
definitions whose names cannot be matched to a parsed declaration, such as
an anonymous default export. The files of other languages are still searched
for names. Constructors, entry points, methods
an interface declares, C struct and enum tags, fields, variables and constants
are not judged.

The search covers what Git tracks, plus untracked files Git does not ignore in
the working tree. That includes files `.graphignore` or `--ignore-file` keep out
of the index, but not [credential
stores](trust-and-security.md#credential-store-path-exclusions). Binary files
outside the index are passed over. `W_UNUSED_SCAN_INCOMPLETE` reports what else
was not searched: unreadable files, files over 16 MiB, submodules not selected
with `--submodules`, files a sparse checkout leaves out, and the rest of the
repository when `--repo` names a directory inside it. To judge one directory,
run at the repository's top level with `--in` instead.

Check a definition before deleting it. These uses are not found:

- A name built entirely at run time, or by a C macro only from its arguments
  (`a##_##b`). A beginning such as `"cmd_" + x` is recognized, and an ending
  such as `"%s_view"` when it starts a word of the name. A single character is
  not, nor are parts joined by a call, as in `"_".join(parts)`. Go functions
  and types are left out of this, since Go cannot look them up by name.
- A name only in generated or other files Git ignores.
- A name a framework calls by convention, when nothing in the definition shows
  it and the name is not on the command's list.

Code used only by unused code is not listed until its user is removed, so run
the command again after a deletion.

Run `entire graph cycles --repo .` to see which files can reach one another
through recorded `IMPORTS`. A group lists every internal file edge, so loops
that share a file appear together. A single file qualifies only if it imports
itself. External targets are excluded. With no cycles the command prints
`No import cycles recorded.` and exits 0. JSON returns an empty `cycles` array.

A `breakable` label identifies a possible place to split a cycle. The engine
recognizes function-local imports in Python, JavaScript and TypeScript
(including scripts in Vue, Svelte and Astro), PHP includes, Lua loaders
and Bash source commands. JavaScript default arguments run when the
function is called. Python defaults run when it is defined. The positive
branch of a Python `TYPE_CHECKING` guard also qualifies when the name or
module resolves to `typing` or `typing_extensions`, including through an alias.

The full snapshot appends `breakable_import` evidence with the reason and
source line to a resolved import. An eager import between the same files
keeps the edge unmarked. Missing scope evidence also leaves an edge
unmarked. The report reflects recorded imports and can be incomplete.

Run `entire graph cycles --repo . --condensed --json` to see `components`
and directed `links` between them. The two views use the same component
numbers, so cycle numbers can have gaps. Each indexed file appears in one component,
including isolated files. Each link's `edge_count` counts distinct importing
and imported file pairs. When it is one, `single_edge` identifies the exact
import to inspect. In text this link carries the label `[single edge]`.

**Check an import boundary**

Run the example from the repository root with the installed plugin.

```sh
entire graph check-imports --repo internal/cli/testdata/import-check --from ui --forbid-import storage
entire graph check-imports --repo internal/cli/testdata/import-check --from ui/safe.ts --forbid-import storage
```

The first command prints `"ui/panel.ts" -> "storage/db.ts"` and exits 5.
The second exits 0 with empty stdout. The public interface imported by
`ui/safe.ts` imports storage indirectly. Only recorded direct `IMPORTS`
between indexed files count, including those attached to symbols.
External and unresolved endpoints are excluded.
The rule covers only the parent repository. Both the working-tree and
committed checks ignore local `graph.submodules` and `graph.nestedRepo`
settings and reject `--submodules` and `--nested-repo`.

Both paths are required. Use a repository-relative file or directory with
`/` separators, or `.` for the whole repository. Matching is case-sensitive
and respects path components, so `storage` excludes `storage_public`.
Colons inside names are valid. Drive prefixes and backslashes are rejected.

For a cached check of the committed tree, use
`entire graph check-imports --repo . --head --from ui --forbid-import storage --json`.
`W_HEAD_WORKTREE_DIFFERS` names changed indexed files in either scope.
Text lists sorted, quoted file pairs on stdout and sends warnings, relevant
partial failures and missing paths to stderr. JSON includes `from`,
`forbid_import`, `violations` (each with `from` and `to`), `incomplete`
and `partial_failures`, plus `warnings`, `missing` and `next_steps` when
applicable. A nonzero result also gives a one-line reason on stderr.

The first applicable condition determines the exit status.

1. Invalid arguments, analysis errors and failed writes exit 1.
2. A known violation exits 5 even when coverage is incomplete.
3. An incomplete inventory exits 4. A file limit, unreadable directory or
   ignore policy, skipped mount or incomplete Git directory discovery can
   hide either path, so the check cannot establish that it is absent.
4. A path matching no indexed file in a complete inventory exits 2, even
   when the other path has parse failures.
5. A partial failure affecting either scope or the whole snapshot exits 4.
6. Otherwise the check exits 0. Working-tree and policy exclusion warnings
   alone do not change the result.

For multi-name `def` requests, `--max-context-bytes` covers the entire invocation,
including every card and body. A positive budget smaller than the number of names
is rejected before indexing or writing output. Zero remains unbounded. JSON
requests also fail when their complete structural envelope cannot fit.

The default `neighbors --relation CALLS` includes both `CALLS` and `CONSTRUCTS`.
Every command that takes `--relation` (`neighbors`, `path`, `edges`,
`relation-diff`, `snapshot-query`, and `snapshot` and `symbols`, which share the
`edges` flags) reads it as one or more relation types, comma-separated or
repeated, in any case, and keeps the union. An unknown type is an error that
lists the valid ones (`capabilities --json` lists them as
`supported_relation_types`); it is never answered as an empty result. So is a
value that names no type, such as `--relation ""`. `snapshot-query` also
accepts any type the loaded snapshot carries, since a newer-minor snapshot can
hold types this build does not emit. The `neighbors` JSON `relation` field
reports the list it followed, upper-case and comma-joined, for example
`"relation":"CALLS,IMPORTS"`; with a list, agent and text output tag each edge
outside `CALLS` with its type.
The caller and callee lists in `impact` also include `ASYNC_CALLS`.
`impact` on a constant lists the code that reads it (`READS_FIELD`) under
`Readers`; JSON carries a `readers` section only when there is one. `risk`
weighs callers, callees and type consumers only; it does not count readers.
`impact` on a method also lists the callers of every method it overrides or
implements, following `OVERRIDES` up to eight levels, marked
`[via Base.run, through base]`. Such a call may dispatch to another override,
so the entry is at best partial evidence. `impact` on a class, interface or
struct lists the callers of its methods, marked `[via Type.method, through member]`.
JSON carries the same `via` and `detail` fields. An entry reached through a
partial hop is never labelled confirmed. With `--depth N` above two or `all`, the
walk also starts from those methods, and each path shows the step back to the
focus, as in `<-OVERRIDES- Sub.run`; the steps count toward the depth. From a
base method the walk follows its callers and type consumers, not other methods
that override it: a sibling override and its own callers do not depend on the focus.

`impact` lists uses of a function as a value under `References` (the optional
`references` section in JSON). The Rust engine reports JavaScript, TypeScript
and Vue, Svelte and Astro scripts in fast and full profiles. The full profile
also includes Java method references, Python and Go. For example, `items.map(fn)`, `{ handler: fn }`,
`opts.fn ?? fn` and Python's `map(fn, items)` reference `fn`. An invocation
such as `fn(item)` also appears in `Callers` if the same function uses both
forms. To inspect individual edges, use
`neighbors --relation X-ENTIRE:REFERENCES --direction in --profile full`.

For a Go function or method, `neighbors` (direction `in` or `both`) and
`impact` warn that value references are excluded from caller lists
(`W_VALUE_REFERENCES_UNMODELLED` in JSON). Check the suggested `grep` hits for
uses such as assigning the function to a variable, passing it as an argument,
or storing it in a struct field or map. Confirm each hit refers to the same
declaration before counting it as a dependent.

For Java methods, incoming `neighbors` queries for callers or references and
`impact` warn outside the full profile that method references are missing
(`W_JAVA_METHOD_REFERENCES_NOT_READ` in JSON). For Python functions and
methods the same queries warn that the profile omits value uses
(`W_VALUE_REFERENCES_NOT_READ`). Use `--profile full` for both languages.

For a Swift symbol, `neighbors` warns when a search for incoming `CALLS`
returns no results. JSON includes `W_SWIFT_CALLERS_MAY_BE_MISSING`.
Text and agent output include the warning message. Check the source for
unresolved calls before you remove a declaration.

For OCaml, the Rust engine excludes local `let ... in` bindings from
`def`. If one file defines a top-level `helper` and another defines only
a local `helper`, `def helper` returns the top-level function. Its callers
in `neighbors` and `impact` exclude calls to the local binding.

For Ruby, `neighbors --direction in` on `Invoice.initialize` excludes a
module that only declares the nested class. Use `--profile full` to include
a module that calls `Invoice.new`.

For Vue single-file components, a resolved component tag also creates a
`CALLS` edge. A child’s callers include the enclosing component, even inside
slots. Full snapshots record each opening tag as `render_site` evidence on
that edge, following ordinary calls and subject to the eight-item limit.
Native elements and ambiguous registrations produce no render edge.
Template handlers can resolve independently of the child. Parent listeners
use `LISTENS_ON` and inline emissions use `EMITS`.

For a JavaScript, TypeScript or Vue symbol, the same answers add a
`W_INVENTORY_MENTIONS_UNMODELLED` warning and line when the symbol is mentioned
by name in a source with incomplete call coverage. This includes inventory files
(Svelte, Astro, HTML, Handlebars, Pug, CoffeeScript, LiveScript, Elm, Mint), or
a Vue template or unsupported script. A resolved tag may also appear in the
warning because the scan includes other expressions. The warning names files
to check for missing callers. This bounded text scan can match comments or
unrelated symbols of the same name. It reports skipped files and exhausted
scan budgets even when no mention was found.

Cache visibility differs by command and format. JSON from `def`, `query`, `impact`,
and `neighbors` includes cache fields. Text output from `impact` and
`neighbors` starts with an `Index: cache-hit` or `cache-miss` header. Agent
output from `query` and `neighbors` normally uses that header, compacting it
to `I:hit`/`I:miss` under a tight byte budget and potentially omitting it under
an extreme cap. `query --format text` and `explain` report no cache state.
`explain` alone skips the per-user fallback cache directory. See the
[operations cache guide](operations.md#cache).

### Package dependencies

Each dependency declared in `package.json`, `Cargo.toml`, `pyproject.toml`,
`pom.xml` and `go.mod` is a symbol of kind `dependency`. It sits on the
manifest line that declares it, and its signature holds the section and the
version constraint as written, for example `devDependencies: jest 29`,
`dependencies: json (package serde_json) 1` or
`require: golang.org/x/sync v0.7.0 (indirect)`. `impact` on such a record
lists its importers, the files that import the package:

```sh
entire graph impact --repo . --symbol react --kind dependency
```

`--kind dependency` is often needed: the generic key record of a JSON or TOML
manifest has the same name on the same line. An import is linked to the
nearest manifest that declares the package. npm looks in every enclosing
`package.json`. A Maven module also looks in the parent POM its `<parent>`
names (`<relativePath>`, by default `../pom.xml`; none with `<relativePath/>`). A crate, a Python
project and a Go module use only their own manifest. Cargo matches the
dependency key, so renamed and `workspace = true` dependencies resolve. Python
names are compared after PEP 503 normalization. An import that resolves to a module of the
repository links only to a path dependency (Poetry `path` or a
`[tool.uv.sources]` `path`) whose directory contains that module. Go takes the longest required
module path that prefixes the import. Maven needs a `groupId` that prefixes the
imported package and narrows to one artifact. An import of a class in another module of
the repository links to the dependency that names that module's own `groupId`
and `artifactId`, with `${project.groupId}` read as the declaring module's own. When no rule decides, there is no
link: `import yaml` is not linked to `PyYAML`. A dependency record with no
importers is not proof that nothing uses the package. A dependency declared with a local
path (Cargo or Poetry `path`, a `[tool.uv.sources]` `path`, npm `file:` or
`link:`, a go.mod `replace` by a local directory) links only when that
directory holds the ecosystem's manifest and, for an import resolved to a file
of the repository, contains that file. A path outside the repository links nothing; an npm
tarball (`file:pkg-1.0.0.tgz`) is linked by name. A versioned `replace` applies
only to that version. Maven `${...}` references in a
dependency are read from the module's coordinates and the `<properties>` of the
module and its parents; one that cannot be read matches nothing. A manifest its parser
rejects is reported as an `E_PARSE_ERROR` partial failure and has no
dependency records. Registries and lockfiles are not read.

### Dependency paths and tests

```sh
entire graph impact --repo . --symbol WriteText --depth 5
entire graph impact --repo . --symbol WriteText --depth all --format json
```

Depth accepts any positive integer. Depths one and two keep the original
overview. Larger depths and `all` load the full snapshot and walk incoming
`CALLS`, `ASYNC_CALLS`, `CONSTRUCTS`, `USES_TYPE`, `PARAM_TYPE`, `RETURNS_TYPE`,
`EXTENDS`, `INHERITS`, `IMPLEMENTS` and `OVERRIDES` edges. The walk ends at
`TESTS` sources, including Jest and Vitest spec files, and named test functions
in conventional test paths.
In Go these include Test, Fuzz, Example and Benchmark entry points.
Listing a benchmark does not run it.
It follows calls through shared helpers and always expands the focus.
`--exclude-tests` skips test paths and test sources. Containment, co-change and similarity cannot bridge two paths.
A test is a symbol in a conventional test path or a `TESTS` source. In Rust
this includes functions in a `#[cfg(test)]` module and `*_tests.rs` files. A
function in a `#[cfg(test)]` module without a test attribute is test support:
test code, listed under `Test helpers`, never recommended as a test to run.
`neighbors` and the depth-one and depth-two `impact` overview use the same rule
to list tests apart from production callers.
A missing path never proves a change is safe.

Under `--limit`, each `impact` section keeps direct entries before transitive
ones, production code before tests, and resolved relations before guessed ones;
`total` still counts every match. A `--max-context-bytes` cut ends with
`!output-truncated: N of M lines dropped`. `neighbors` reports a limited list
with `incoming_total` / `outgoing_total` in JSON and "showing N of M callers"
in text. When callers are listed without `X-ENTIRE:REFERENCES`, uses of the
symbol as a value appear beside them as `value_references` and
`value_references_total` in JSON and "Used as a value (N)" in text. A call site
with further calls to the same callee lists their lines
(`additional_lines`, and "+2 more call sites at lines 8, 10" in text).

`evidence_state` never claims more than the graph's completeness allows. When
parse failures can affect the query's language, a `degraded` snapshot caps the
answer at `partial` and an `unsafe` one at `requires_verification`, and an edge
that starts or ends in a file whose parse failed is at most `partial`. The
`evidence_note` then names the failed files and lists the flagged locations it
asks the reader to check.

Text shows covering tests first, then dependents, with one chain per row.
`--limit` caps displayed rows per section. JSON adds `traversal.results`
and `traversal.covering_tests` to the two-hop overview. These lists include
all retained paths. Steps start at the focus and record the original
`from_id` and `to_id`, traversal direction, relation, confidence, resolution
and source evidence. The walk expands each symbol once, keeping alternate
shortest incoming edges at a join. For `all`, JSON depth is 0.

The deep walk defaults to 5,000 visited nodes including the focus
(`--max-nodes`), 20,000 examined edges (`--max-edges`), 5,000 retained paths
(`--max-paths`) and 20,000 steps across all paths (`--max-path-steps`).
Reaching a requested depth sets `depth_reached` without degrading evidence.
When a work budget prevents further traversal, `traversal.stop_reasons` identifies
it and `counts_lower_bounds` is true. Parse failures in the query’s language
scope set `incomplete_source_graph` and `counts_lower_bounds` without stopping
the walk. These budgets apply after loading the graph.

## Read an existing index

These commands read the committed-tree SQLite store without building it. If
the store is unavailable, run `entire graph index --repo . --head` with the
same profile, cache directory, per-file parser limit and ignore/include policy. See the
[store contract](store-contract.md) for matching and validation rules.

| Command | What it does |
| --- | --- |
| `store` | Returns a JSON descriptor with the absolute path and entry digest for local read-only consumers. |
| `context --task "…"` | Returns ranked symbols, relations, and test suggestions as JSON. On an exact miss, `--allow-ancestor N` permits up to five first-parent steps. An ancestor answer includes a `stale` block and withholds results from changed files. |

## Analyze changes

| Command | What it does |
| --- | --- |
| `commit <ref>` | Entity-level change list for a commit vs its first parent, with heuristic dependent counts. |
| `diff --base A --head B` | The same between two refs. `analyze` is an alias of `diff`. By default it compares the two tips, so work that reached `A` after `B` branched off is listed as `B`'s change, often as removals. `diff A...B` or `--merge-base` compares `B` with the merge base of `A` and `B`, like `git diff A...B`, and notes it as `W_MERGE_BASE_COMPARISON`; `A..B` is the tip-to-tip form. When `B` was merged into `A` that range is empty, so `B` is compared with its merge base with the first parent of the merge that brought it in, which lists all of `B`'s own commits and none of `A`'s even when `B`'s tip merged `A`, and `W_MERGED_BRANCH_FALLBACK` says so. A `B` on `A`'s first-parent history (no commits of its own, or fast-forwarded into `A`) leaves no record of its range, so nothing is compared and the note says why. In a shallow clone whose history stops before the merge base, the error says so and suggests fetching more history. Changed files the diff does not analyze (lockfiles and other files outside the graph index, inventory-only languages, files with no parser) are listed under "Changed, not analysed" and carried in JSON as `W_CHANGED_NOT_ANALYZED` or the warning that skipped them; past 200 files one record counts the rest. Comments and the whitespace between tokens never count as a change, except comments that tools read (a shebang; a comment that opens with a symbol, or whose first word joins two parts with a colon or is a known tool key or pragma, such as `//go:build`, `// +build`, `//  @ts-check`, `{$IFDEF}`, `# type: ignore` or `// synopsys translate_off`; Rust inner doc comments; SQL executable comments and optimizer hints such as `/*!80000 ... */`, `/*+ ... */` and `--+`; linter, formatter and coverage suppressions such as `noqa`, `nolint`, `eslint-disable`, `prettier-ignore` and `istanbul ignore`; and Go's cgo preamble; prose labels such as `SAFETY:` or `Note:` are ordinary comments). Which edits count as real follows the fail-safe rule in [What diff counts as a change](#what-diff-counts-as-a-change). An edit inside a method reports the method, not its class. Renaming or reordering members also changes the class, since a member's kind and name mark its place in the class's key. In languages parsed with a bundled grammar, a changed attribute, decorator, annotation or doc comment is reported as `decoration_changed`. A file with a generated-code marker (`Code generated ... DO NOT EDIT.`, `@generated`, `<auto-generated>`) gets an info warning `W_GENERATED_FILE` in JSON and a `generated` label beside its path in text, and its `risk` entries are labelled `generated`. |
| `checkpoint <id>` | Analyzes the commit behind an Entire-Checkpoint trailer. |
| `relation-diff` | Relation-level change list: relations added, removed, or changed (same type and ends, different confidence or resolution), keyed by type and the stable IDs of both ends. `--base` defaults to `HEAD` and `--head` to the working tree; any other commit is built from its tree without a cache. `DEFINES`, `CONTAINS` and `FILE_CHANGES_WITH` are compared only when `--relation` names them. `--file` keeps relations with an end in the file. `--repo` must name the checkout root; subdirectories are rejected with exit 1 before building a snapshot. |
| `risk` | Combines semantic diff and impact to classify risk and recommend tests. Defaults to `HEAD~1` through `HEAD` and up to five entities. Use `--base A --head B`, a `A..B` range, a merge-base `A...B` range (or `--merge-base`, as for `diff`) or `--checkpoint <id>` to select the change. `--repo` must name the checkout root; subdirectories are rejected with exit 1 before building a snapshot. Changed files the diff does not analyze are listed under `CHANGED, NOT ANALYSED`. Tests that call a changed entity are listed separately and do not raise its level. A change with nothing to judge, such as an empty range or one only in inventory-only languages, reports `NOT ASSESSED` with the reason instead of a level. Files the graph could not fully read are listed once per report under `PARTIAL FAILURES` (JSON `partial_failures`, at most ten, with `partial_failures_omitted` counting the rest). An entity carries an "evidence may be incomplete" limitation only when such a file shares its language family or a relation links it to the entity's file; otherwise the failures are marked repository-wide (`partial_failure_scope`). `--fail-on low|medium|high` and `--max-dependents N` turn the report into a gate: after writing it, the command exits 5 when the overall level is at or above `--fail-on`, or when an analyzed entity has more than `N` graph dependents: its production direct callers plus the distinct production symbols that use it as a type (`incoming_type_consumers`; types the entity itself uses do not count), not the diff's short-name dependent count. A `NOT ASSESSED` change never meets `--fail-on`, an entity the graph did not resolve (JSON `graph_resolved: false`) has no count for `--max-dependents`, and entities beyond `--max-entities` are not judged; each case is a note in the gate (JSON `gate`, with `failed`, `reasons` and `notes`). `--format markdown` writes the report as a pull-request comment or job summary, escaping repository text and staying under 60,000 bytes. The [GitHub Action](risk-gate-action.md) runs this on pull requests and keeps one comment up to date. |

### What diff counts as a change

The rule is fail-safe. A definition's edit is reported as no change only when
the change tokenizer for its language is certain that every differing byte is
a comment or insignificant whitespace. Each tokenizer reads exactly the
constructs it models; on meeting anything else, or a literal, comment, tag or
block left open, it keys nothing for the file, and every definition in that
file is compared by its bytes, as before this rule existed. Hiding a real
change is the error this rule prevents; reporting a comment-only edit as a
change in a construct listed below is the accepted cost. A decoded source
(UTF-16, UTF-32, Windows-1252) carries its encoding in its module key, so
re-saving it in another encoding is still reported.

Keyed with certainty:

- Every language parsed with a bundled grammar, for a file that parses without
  syntax errors. Text the grammar leaves outside every node is kept as content.
- Apex, Verilog, SystemVerilog, Common Lisp, Pascal, Fortran (free and fixed
  form), COBOL, Visual Basic .NET, GDScript, Groovy, DreamMaker, Robot
  Framework and PowerShell, read by a table that lists each language's
  literals, escapes and comments. PowerShell's table knows `'...'` with
  doubled quotes, `"..."` with backtick escapes and doubled quotes, the
  here-strings `@'...'@` and `@"..."@`, `#` and `<# #>` comments, which start
  only after whitespace, and a backtick that escapes the next byte outside a
  literal (`` `# `` is no comment); whether whitespace separates two tokens
  counts, since it separates command arguments (`a -b` against `a-b`), while
  its amount does not. `#Requires` and comment-based help in a `<# #>` block
  stay content.
- Markdown (`.md`, `.markdown`, `.mdown`, `.mkd`, `.mkdn`, `.mdwn`), keyed byte
  for byte, whitespace included, except the text of an HTML comment that
  forms its own HTML block: editing that text is no change, while adding,
  removing or moving the comment still is. The comment must open its line
  after at most three spaces and close with `-->` and nothing after it; a
  comment over several lines must start at the margin after a blank line.
  `<!--` inside an inline code span, a fence or front matter is text, and so
  is a comment HTML would end elsewhere (text holding `--`, opening with `>`
  or `->`, or ending with `-`), a conditional comment, a server-side include
  and a comment a tool reads.
- MSBuild, XAML, Razor, Blade, Liquid, Vue, Svelte and Astro: markup, XML and
  HTML comments (in MSBuild, XAML, Vue, Svelte and Astro; conditional comments
  and comments a tool reads are kept), the template comments `@* *@`,
  `{{-- --}}`, `{% comment %}` and `{% # %}`, CDATA and raw-text elements kept
  byte for byte, and script elements read with the JavaScript or TypeScript
  grammar. Blade `{{ }}`, `{!! !!}` and `@php`, Liquid `{{ }}` and `{% %}` and
  Vue `{{ }}` end at their first closer, as their engines read them, inside
  attribute values too, and are kept byte for byte. Razor and Svelte or Astro
  code, and Blade directive arguments, are read only when plain: simple
  one-line literals without escapes, brackets or `@`, balanced brackets, no
  comment, and in JavaScript no `/` and no nested braces.

Whitespace counts only where removing it would split or join a token (Lisp
`*global*` against `* global*`, COBOL `A-1` against `A - 1`). It also counts in
Markdown, between two PowerShell tokens on a line (whether they are separated,
not by how much), in Razor, Blade and Liquid output, in a Svelte file whose `<svelte:options>` sets
`preserveWhitespace`, inside the arguments of a C, C++ or Objective-C call
whose callee may be a stringifying macro, and inside a Rust macro invocation
that may stringify its tokens; there, whether two tokens are separated counts.
A Rust macro may stringify when it is named like `stringify!`, `assert!` or
`debug_assert!`, or is a `macro_rules!` macro of the same file that uses
`stringify!`, also when nested in another macro's tokens. A C-family callee
may be a stringifying macro when the file or a repository header (`.h`,
`.hpp`, `.inc` and similar, in either compared tree) defines it as a
function-like macro, also after `::`, `.` or `->`, or when the file does not
define it as a function and it is spelled like a macro (all capitals) or like
a stringifying one (a word part `assert`, `stringify`, `check`, `expect`,
`require`, `verify`, `ensure` or `fail`, or `str`, `xstr`). Any other
lowercase callee is taken to be a function; when the header lookup fails, runs
past the diff's time budget or lists more than 8 MiB of names, only the file's
own macros and the spelling rule apply. A COBOL column-7 `*` line counts as
code, because fixed and free format cannot be told apart from the file.

Compared by bytes (the file falls back):

- Any file with a syntax error, or with a literal, comment, tag or block left
  open, or a token that crosses a declaration's boundary (Razor
  `return 1;}int F()` on one line).
- PowerShell with a block comment holding another `<#`, an expression in an
  expandable string (`"$(...)"`), a braced
  variable name (`${a#b}`), the stop-parsing token `--%`, curly quotes, a
  here-string opener with text after it or a closing line after a backtick, a
  comment marker not after whitespace (`a#b`, `(#`, or after a
  backtick-escaped space or line end), help written as `#` comments (`# .SYNOPSIS`), an
  Authenticode signature block, a carriage return without a line feed, or
  text that is not UTF-8.
- Markdown comments, compared as text, in a file that opens another HTML block
  (`<div>`, `</p>`, `<?php`, `<!DOCTYPE`), names a raw-text element such as
  `<pre>`, `<script>` or `<textarea>`, holds `$$` math, opens a fence away
  from the margin (in a list item or quote), or holds a comment over several
  lines in a place this rule does not accept, ends a line with a carriage
  return alone, or holds a character a reader may take for space or nothing
  (a byte order mark, a no-break, zero-width or other Unicode space, NEL or a
  Unicode line separator); and comments after front matter that a reader
  without front matter reads differently: front matter counts only when it
  opens on the first byte with an exact `---` or `+++` line, closes at the
  first line repeating that marker exactly with no `...` line before it, and holds no backtick,
  tilde or `<`.
- Markdown that is not UTF-8 or holds a control byte other than tab, line feed
  and carriage return (form feed, NUL, DEL, ...), compared by its bytes.
- Fixed-form Fortran with a tab or a non-ASCII byte, such as a byte order
  mark, in columns 1-6.
- Java and Scala comments holding a `\u` escape; Groovy files with a `\u`
  escape, a `$` (GString interpolation, dollar-slashy strings) or a `/` outside
  a `//` or `/* */` comment (slashy strings and division read alike);
  free-form Fortran with a Hollerith constant (`5H !x`); a Pascal comment
  holding another comment opener, since whether comments nest depends on the
  compiler mode.
- DreamMaker embedded `[...]` expressions and raw strings (`@"`, `@{`, ...);
  GDScript node paths (`$Node/Path`, `%Unique`) and `&"..."`, `^"..."`
  literals; SystemVerilog macro stringification and token pasting; Visual Basic
  interpolated strings, curly quotes and XML literals; COBOL with
  `DECIMAL-POINT IS COMMA`; Robot Framework backslash escapes.
- Template code inside a Razor, Blade or Liquid raw-text element
  (`<script>`, `<style>`, `<pre>`, ...), which the engine runs before the
  element ends.
- Razor control blocks (`@if`, `@foreach`, ...), code blocks holding markup,
  other Razor transitions or a literal that is not simple, and Razor
  expressions that are not plain or continue with `?.`, `?[` or `!.`; Svelte and Astro expressions that are not
  plain (a regex or division, a template literal, a comment, nested braces,
  markup); Blade directive arguments that are not plain; Vue custom blocks such
  as `<i18n>` and templates in another language such as Pug; a DOCTYPE with an
  internal subset; text with `&` joined across a dropped comment, which could
  form a character reference.

## Export

Bulk NDJSON streams. These default to the **committed tree**; pass
`--worktree` to stream the working tree instead. To save a stream, pass
`--output <path>` rather than redirecting: a shell redirect writes whatever
that shell encodes in, and Windows PowerShell 5.1's `>` is `Out-File`, whose
default is UTF-16LE. `snapshot-query` refuses such a file by name.

| Command | What it does |
| --- | --- |
| `snapshot` | The whole graph: header, files, externals, symbols, relations, summary. Also supports `--format compact-ndjson` and the experimental `--format scip`. |
| `symbols` | Symbol records only. There is no name filter; grep the stream, or use `query`/`def` for a targeted lookup. |
| `edges` | Relation records, filterable server-side with `--to`, `--from`, `--relation`, `--min-confidence F`, `--confidence-below F`, `--resolution R[,R...]` and `--provenance EXTRACTED\|INFERRED\|AMBIGUOUS`. Every filter given must hold. |
| `snapshot-query` | Queries a saved compact snapshot without rebuilding the graph. |

Stream and record formats are specified in
[snapshot format](snapshot-format.md).

### Include local checkouts

In a Git repository, Graph skips submodules and nested clones by default. Run
`entire graph health --repo . --json` to see the paths and reasons. Both
committed and worktree snapshots list disabled submodules in the header.
A committed snapshot uses the parent tree for this list. A worktree snapshot
uses the Git index, so staging a gitlink adds it to the list and staging its
removal takes it off.

Use either selection independently, or combine them. Repeat `--nested-repo`
for each nested clone you want to include.

```sh
entire graph snapshot --repo . --submodules
entire graph index --repo . --head --submodules --nested-repo components/lib
entire graph impact --repo . --head --symbol load --submodules --nested-repo components/lib
```

- `--submodules` reads each initialized submodule at the exact commit recorded
  by the parent's HEAD. A missing checkout or unavailable pin is reported in
  [`checkouts`](snapshot-format.md#streaming-ndjson) and skipped. Graph never
  initializes, updates or fetches a submodule. Linked worktrees can use
  initialized modules in their private or shared Git directory.
- `--nested-repo <path>` reads a named local checkout at its own committed
  HEAD. Use a clean slash-separated path relative to the parent repository
  root. Missing names, symlink traversal and overlaps with tracked paths,
  submodules or other selected roots are errors. Worktree views also check
  the parent index. Staging a file under a named root or staging the root
  as a gitlink blocks that selection until the overlap is removed.

In a plain directory with sibling clones, use a worktree view and name
each clone you want to include.

```sh
entire graph snapshot --repo . --worktree --nested-repo consumer --nested-repo library
```

Graph reads ordinary workspace files and the named commits. The snapshot
header lists unselected sibling clones as `nested_repository` entries with
`"skipped": "disabled"` and no commit. Ignored clone roots stay out of the
header even when a deeper directory contains its own `.graphignore`.
The parent commit and tree stay empty. Without a selection, the filesystem
walk still reads live files in these directories. A plain workspace has no
parent Git configuration or submodule pins.

Child reads always use those commits, including when the parent uses
`--worktree`. For a `--head` answer, `W_HEAD_WORKTREE_DIFFERS` compares each
child file with its selected commit. A clean submodule checked out at a
different commit can still differ from the pin.

The selection is one level deep. Child paths are prefixed with
the checkout path, so references can resolve across the combined file list.
The parent's ignore policy and the child's committed `.graphignore` apply.
In a plain workspace, a rule in `parts/.graphignore` that excludes `first/`
also excludes the files and commit of `--nested-repo parts/first`. An
explicit `--include-file` entry for `parts/first/lib.ts` reopens only that
file. The commit appears in the header only if a reopened file exists and
the child's committed policy allows it.

To make the selection local to this repository, run either or both commands
at its root.

```sh
git config --local graph.submodules true
git config --local --add graph.nestedRepo components/lib
```

Flags add to the local selection. Duplicate names count once. Git interprets
`graph.submodules` as a boolean. An invalid value stops the command. To stop
following submodules, set `graph.submodules` to `false`. To clear the named
list, run `git config --local --unset-all graph.nestedRepo`. Global config,
included config files and checked-in manifests cannot opt you in.

Use the same selection for `index`, `health`, `snapshot`, `symbols`, `edges`,
`query`, `def`, `neighbors`, `impact`, `explain`, `file`, `path`, `entry-points`, `unused`,
`cycles`, `store` and `context`. Cache entries distinguish the paths and
commits used.
Ancestor context requires matching child selections and commits. Revision
comparisons ignore local checkout settings on both sides.

## Diagnostics

| Command | What it does |
| --- | --- |
| `health` | Reports source indexing coverage and diagnostics for committed HEAD. Reuses a matching index or builds one. `--refresh` rebuilds and invalidates derived query caches. `--strict` exits 4 on any structural failure. |
| `configure` | `--log=true` or `--log=false` sets [local invocation logging](operations.md#invocation-logging) for this user across repositories. |
| `doctor` | Checks the provider environment and reports its no-egress policy, plus the cache location and size (`--cache-dir` selects the root). Fails when the Rust engine is missing, does not start, or does not complete a provider exchange of this wrapper's protocol version, and warns about a second `entire` on PATH. `--repo DIR` also fails when that repository's guide or Claude Code hook is missing, stale or unresolvable, including from a linked worktree. `--assert "<command line>"` validates flags without running the command. |
| `cache prune` | Removes cache artifacts unwritten for `--older-than` (default `30d`), staging files left by killed runs, and older idle version directories. `reclaimable_files` counts automatic cleanup candidates separately. `--dry-run` reports without removing. |
| `version` | Prints the installed version. `--json` also reports the provider and parser identity revision. |
| `help` | Lists public commands. Use `help setup` or `setup --help` to see setup actions and flags. |

## Report

| Command | What it does |
| --- | --- |
| `statusline` | Renders index status, session token estimates, and context window usage when available. Claude Code runs it when you [opt in](agents.md). |
| `stats` | Reports Graph and exploration usage in local coding-agent transcripts for humans. It can cache summaries locally unless you pass `--no-cache`. |

`stats --verbose` shows session and call counts for Claude Code, Codex and Cursor.
With `--format json`, `by_host` maps each contributing host (`claude`, `codex`,
`cursor`) to its session count, graph and exploration calls, returned bytes and
reported token usage. The top-level totals cover the same sessions.
See [transcript discovery](operations.md#transcript-discovery) for input formats.

The `stats` headline shows observed follow-up rates and a signed modeled balance with
its assumption and comparison population. An absent follow-up does not prove
an avoided call or measured savings. `--verbose` also retains the legacy
unvalidated 1:1 context model. See [trust and security](trust-and-security.md)
for what the command reads.

The shell classifier is a heuristic over transcript text, not a shell interpreter.
It recognizes quoted operators, pipeline heads, redirects and here-documents;
commands nested in substitutions, subshells or compound shell syntax are not a
complete inventory of executed reads. No transcript commands are executed.

`stats.context_block_bytes` in search responses now includes `file_outline_bytes`.
Existing responses with outlines can therefore report larger totals without a
larger payload. The field totals the costed context blocks, not all response
metadata. Stats reports retain the legacy positive-only savings fields and add
signed `estimated_savings_bytes_unfloored` and
`estimated_savings_est_tokens_unfloored` fields that keep modeled losses.
