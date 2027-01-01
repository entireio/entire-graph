# Semantic Provider Requirements

This document describes the requirements `entire-graph` meets as the semantic
provider consumed by Entire Brain, and the ownership boundary between the two.

Entire Graph owns everything repository-local: tree-sitter parsing and
semantic extraction, repository indexing and its derivative caches, cache
freshness for one requested repository view, the interactive query surface
(`query`, `def`, `explain`, `neighbors`, `impact`), and distribution of the
agent instruction files via `setup`. Entire Brain persists ingested snapshots,
maintains durable memory, and reconciles facts across projects. Its CLI
provides access to that context. The boundary rationale is in
[Entire Brain and Entire Graph boundaries](brain-and-graph-boundaries.md).

## Scope

As a provider, `entire-graph` parses source and emits versioned semantic
facts for ingestion. It does not own the brain store, workspace model, or
cross-repository UX.

Provider responsibilities:

- Tree-sitter parsing.
- Entity extraction.
- Language-specific symbol models.
- Semantic diffs.
- Import, call, inheritance, field access, route, and tool relation extraction.
- Parser capability reporting.
- Partial failure reporting.
- Stable provider contracts for downstream consumers.

## No-egress constraint

Provider indexing is local-only. During indexing, `entire-graph` must not:

- Fetch remote code.
- Download grammars or parser assets.
- Upload telemetry.
- Call hosted model APIs.
- Call remote embedding providers.
- Perform implicit network discovery.

The provider's diagnostic output exposes enough information for Entire Brain
and CI to assert that it can run without network egress.

## Provider integration commands

The provider and export surface includes:

```sh
entire graph version --json
entire graph capabilities --json
entire graph snapshot --repo . --format ndjson
entire graph symbols --repo . --format ndjson
entire graph edges --repo . --format ndjson
entire graph snapshot --repo . --format ndjson --worktree --ignore-file .brainignore
entire graph snapshot --repo . --format ndjson --worktree --include-file .graphinclude
entire graph diff --base main --head HEAD --json
```

This is not the complete user-facing CLI. Run `entire graph help` for the
current command registry and `entire graph <command> --help` for flags.

Whole-repo provider output uses newline-delimited JSON. `snapshot` also supports
the separate, full-snapshot-only `compact-ndjson` artifact described below;
`symbols` and `edges` accept only `ndjson`.

### Stream and artifact formats

The streaming NDJSON contract (record order, lean header vs authoritative
summary, ordering and unknown-record rules), the compact snapshot artifact,
and progress telemetry are specified in
[snapshot format](snapshot-format.md), which is the canonical format
reference.

### Indexing profiles

`--profile full|fast|syntax-only` selects indexing depth. Provider snapshot
commands (`snapshot`, `symbols`, and `edges`) default to `full`; `query` defaults
to `fast` unless the caller selects a profile explicitly. The profile lists
below and `relation_support_by_profile` in capabilities describe support
across all inputs. The snapshot header reports the selected `profile`, its
`profile_limits` (evidence and call resolution), and which families apply to
the selected files.

When the selection includes a Rattle file, `full` and `fast` list
`X-ENTIRE:CONTRACT_REFERENCE`, `X-ENTIRE:PROOF_REFERENCE` and
`X-ENTIRE:GHOST_USE` in `relation_set` even if the file produces no such
edges. The `syntax-only` header lists them in `skipped_relation_families`.
Without a selected Rattle file, both header lists omit these three families.

- `full` — the complete relation graph: `DEFINES`, `CONTAINS`, `IMPORTS`,
  `CALLS`, `CONSTRUCTS`, `ASYNC_CALLS`, `EXTENDS`, `INHERITS`, `IMPLEMENTS`,
  `OVERRIDES`, `USES_TYPE`, `PARAM_TYPE`, `RETURNS_TYPE`, `READS_FIELD`,
  `WRITES_FIELD`, `ACCESSES`, `X-ENTIRE:REFERENCES`,
  `X-ENTIRE:CONTRACT_REFERENCE`, `X-ENTIRE:PROOF_REFERENCE`,
  `X-ENTIRE:GHOST_USE`, `HANDLES_ROUTE`, `HANDLES_GRPC`,
  `HANDLES_GRAPHQL`, `HANDLES_TRPC`, `HTTP_CALLS`, `EMITS`, `LISTENS_ON`,
  `HANDLES_TOOL`, `CONFIGURES`, `SIMILAR_TO`, `TESTS`,
  `RESOURCE_DEPENDS_ON`, `DATA_FLOWS`, and `FILE_CHANGES_WITH`, with full
  evidence. **Semantic-depth and accuracy claims belong to `full`.**
- `fast` — symbol inventory plus `DEFINES`, `CONTAINS`, `IMPORTS`, `CALLS`,
  `CONSTRUCTS`, and `CONFIGURES`; call resolution is shallow and limited to
  single-target, high-precision resolutions — same-file
  `exact`, unique same-package `package`, and import-bound
  `import_resolved`; name-only and pattern fanouts stay full-only. It also emits
  `HANDLES_ROUTE`, `HANDLES_TOOL`, `RESOURCE_DEPENDS_ON`,
  `X-ENTIRE:CONTRACT_REFERENCE`, `X-ENTIRE:PROOF_REFERENCE`, and
  `X-ENTIRE:GHOST_USE`. Evidence is omitted and the deep families
  (type/field/similarity/HTTP/channel/uses-type/override) are skipped and
  their content scans avoided. `TESTS` is limited to the Rust test-scope
  markers: a function in a `#[cfg(test)]` module keeps its `TESTS` relation,
  with only the first evidence item, of kind `test_scope` or `test_support`
  (see [Rust tests](language-support.md#rust-tests)), so consumers can tell it
  from production code. The header still lists `TESTS` among the skipped
  families, since the family itself is not computed. A recursive self-call
  likewise keeps its first evidence item, of kind `recursive` (see `CALLS`).
  JavaScript, TypeScript and Vue, Svelte and Astro scripts also emit
  `X-ENTIRE:REFERENCES` for resolved function values. In this profile the
  relation carries no evidence.
  **Speed/throughput claims belong to `fast`.**
- `syntax-only` — file/symbol inventory and structure (`DEFINES`, `CONTAINS`)
  only, plus warnings, partial failures, and freshness metadata. No relation
  resolution and no per-file content re-read.

Worktree provider snapshots should honor the repository root `.gitignore` before
walking or reading files. Callers may pass repeatable `--ignore-file <path>`
flags for additional gitignore-style exclusions such as `.brainignore`; relative
ignore-file paths resolve against `--repo`, and missing ignore files should fail
closed with a clear error. Callers may also pass repeatable `--include-file
<path>` flags containing gitignore-style inclusion rules. Include files are
applied after `.gitignore` and `--ignore-file`, so they can reopen otherwise
ignored paths. Configuration-derived `core.excludesFile` is deliberately empty
at the Git subprocess boundary and is not part of the effective ignore policy.

A `.graphignore` applies to its own directory and descendants. Patterns can
use `*`, `**`, `?`, character classes such as `[a-z]` or `[!0-9]`, and backslash
escapes such as `\!` and `\*`. A leading slash anchors a pattern at the file's
directory. A deeper matching `.graphignore` can reopen a path with `!`. As in
Git, no `!` rule re-includes a path below a directory that a rule excluded:
with `gen/` then `!gen/keep.py`, `gen/keep.py` stays out, while `gen/*` then
`!gen/keep.py` keeps it. An `--include-file` is the exception and can reopen
paths inside an excluded directory. Also as in Git, a later negation
re-includes a file that an earlier basename rule hid, at any depth: with
`secret.go` then `!*`, `secret.go`, `d/secret.go` and `d/d/secret.go` are all
listed. To keep such a file hidden, put its rule after the negation
(`!*` then `secret.go`) or exclude its directory. Built-in credential
exclusions still win over every `!` rule in `.graphignore` and `.gitignore`;
only a positive `--include-file` line re-admits one deliberately.

A tracked file stays in the working-tree view when `.gitignore` or
`.git/info/exclude` matches it, because Git does not hide tracked files and the
committed listing keeps them. `.graphignore` and caller policy apply to tracked
files in both views.

The root `.graphignore` remains a checkout override in both views. Nested
policies come from the selected revision for committed listings and from disk
for working-tree listings. An explicit `--repo` below an ignored directory
reopens the path to that directory for untracked discovery. Rules inside it
still apply.

## Schema Contract

Provider output uses `schema_version` in `major.minor` form.

Compatibility policy:

- Consumers refuse unknown major versions.
- Consumers may ignore unknown fields within a supported major version.
- If `entire-graph` emits a newer supported-major minor version, consumers should
  warn that some facts may have been skipped.
- Unknown relation types should use an extension namespace, such as
  `X-provider-name:RELATION`.

Provider records are typed; representative record examples and the header,
summary, and unknown-record rules are in
[snapshot format](snapshot-format.md).

## Symbols

Symbols should include:

- `id`
- `stable_id_version`
- `kind`
- `name`
- `qualified_name`
- `file_path`
- `start_line`
- `end_line`
- `signature`
- `body_hash`
- `language`
- `container_id`

### Symbol kinds

Common kinds: `function`, `method`, `class`, `interface`, `struct`, `type`,
`enum`, `trait`, `field`, plus boundary kinds (`route`, `tool`, `workflow`) and
language-specific kinds (`message`, `service`, `rpc`, `table`, `block`, ...).

A named block that runs code without being a declaration is a symbol, so the
calls inside it have a caller: a Rake `task` (kind `task`, named with its
namespaces, as in `ops:fix`), a declarative Ruby `test "..."` and a Zig
`test "..."` (kind `test`; dots in these names are literal), and a JavaScript
or TypeScript class `static {}` block (a `block` named `static` in its class, never a call target).
A block whose name is not a literal gets no symbol. `Rakefile` and `*.rake`
files are read as Ruby. Calls outside every symbol come from the file record
with `top_level_call_site` evidence. Receiver calls such as Ruby's
`Widget.tally` are taken from the syntax tree in Ruby, Python, Swift, Kotlin,
Scala, Julia and PHP: a call in a string interpolation counts, text in a string, regular expression or
comment does not, and a statement with a syntax error gives none. Swift
multi-line strings are blanked whole before parsing, so a call interpolated in
one gives no edge.

`field` is the canonical kind for declared data members of a struct, class,
interface, or record. Properties (e.g. C# properties, TypeScript accessors) map
to the same `field` kind when added, rather than a separate `property` kind, so
consumers have one kind to query. A field carries `container_id` (the enclosing
type symbol), a `signature` of its name and type text, and a `body_hash` of its
type text; its compound ID is stable across edits elsewhere in the file
(including method-body edits) because the ID does not encode line numbers.
Parameters and local variables are not fields and are not emitted as symbols.

Field extraction covers Go/Rust struct fields, Java/C# class fields (and C#
properties, mapped to `field`), and TypeScript class fields and
interface/type-literal properties. C/C++ struct/class fields are intentionally
not emitted because C/C++ field-access relations are not part of the advertised
relation matrix; emitting millions of C register/header fields adds indexing
cost without a consumed relation. Field extraction is declaration extraction
only — Python instance attributes and other inference-based members are out of
scope here and belong to later field-access inference.

The first stable symbol ID version should use a documented compound identity:

```text
<repo-key>:<language>:<file-path>:<kind>:<qualified-name>
```

The fields are joined, not escaped: the `local/<basename>` half of a repo key and
a file path may each contain a `:`, so the ID is addressable and comparable but
is **not** positionally parseable. See "Symbol ID fields are not escaped" in
`docs/snapshot-format.md` for the reads a consumer may rely on.

This is stable across ordinary content edits. Duplicate same-name symbols are
disambiguated by signature hash plus a definition ordinal
(`...#sig:<hash>[#<n>]`) rather than source line ranges, so overloads keep
stable IDs across edits that shift line numbers.

For C++ member functions declared without a body, even a lone declaration
gets a `#sig:<hash>` suffix. The hash covers the emitted `signature` text.
For example, renaming `amount` to `value` in `int Add(int amount);` changes
the ID. Extra spaces between `int` and `Add` collapse during extraction and
leave the ID intact.

Inserting or reordering overloads with distinct signatures preserves existing
IDs. A source-order key could assign an existing ID to a different overload
after insertion. Only declarations with the same compound key and identical
signature text need an ordinal. The first keeps the signature suffix alone,
and later occurrences append `#2`, `#3`, and so on in source order.

File moves and some renames are reconciled in the semantic diff (see below)
rather than in the snapshot ID.
`entire-graph` should document that breakage and emit enough diff data for later
rename reconciliation using body hash, signature similarity, and semantic diff
records.

If a change report spans a file rename or move that cannot be reconciled to
stable symbols, `entire-graph` should emit an explicit warning instead of silently
dropping edges.

Semantic diffs reconcile identity continuity and tag it with explicit
`reconciliation` metadata on each entity change:

- `RENAMED` requires a similarity of at least 0.92 and a unique best match
  in both directions among the original same-file removals and additions.
  A tie for best match leaves separate removals and additions that cannot
  become moves. Claiming a stronger match never promotes a second choice
  to a rename. Untied leftovers remain eligible for cross-file moves.
- `MOVED`: a symbol moved across files (a removed entity in one file matched to
  an added entity in another with similarity at or above 0.92). The change
  carries `old_path`/`new_path` and is reported on the destination file; if the
  name also changed, `old_name`/`new_name` are set.

When a move has multiple equally similar destinations (within 0.05), the
provider reports the pair as remove/add and emits a `W_MOVE_AMBIGUOUS` warning
in the diff `warnings` array rather than guessing.

A file rename whose content is byte-identical on both sides has no entity-level
delta to reconcile, but the file path is a component of every symbol ID in it,
so the rename still re-identifies every symbol. Such a file is reported with a
single module-scope `moved` change carrying `old_path`/`new_path` and
`reconciliation: MOVED`, so a pure rename is never indistinguishable from an
empty diff.

## Relations

Relations should include:

- `from_id`
- `to_id`
- `type`
- `confidence`
- `reason`
- `warning_codes`

Schema `1.1` adds optional relation fields (additive; tolerant readers ignore
unknown fields):

- `relation_scope`: `file`, `module`, `workspace`, `external`.
- `resolution`: how the target was resolved, e.g. `exact`, `package`,
  `import_resolved`, `type_inferred` (receiver-type-inferred calls),
  `name_only`, `pattern`
  (later: `runtime_trace`, `unresolved`).
- `target_kind`: `symbol`, `file`, `external`, `route`, `resource`, `channel`,
  or `config`.
- `evidence`: array of compact `{kind, file_path, start_line, end_line, detail}`
  source pointers. Several facts can justify one edge — forwarding three caller
  parameters into the same callee is three `DATA_FLOWS` flows on one relation —
  and the array holds all of them, in a canonical order, not one representative.
  For `DATA_FLOWS`, both endpoints can contribute. For example, if `A`
  forwards a parameter to `B` and `B` returns the result of calling `A`,
  the `A → B` edge carries both source locations. The stream emits that
  edge after scanning the later endpoint file. Evidence follows file and
  symbol traversal order, then the canonical flow order within each symbol.
  The first flow determines `reason`, `confidence` and resolution metadata.
  The provider [spills pending flows to local temporary storage](trust-and-security.md#what-it-writes)
  above a shared memory budget. Spilling preserves the same order and evidence.
  The first eight flows fit on each edge. If more flows justify the edge,
  `EVIDENCE_TRUNCATED` marks the partial array and `evidence_dropped` counts
  the omitted flows across both endpoints. Absent and zero both mean that
  the array is complete.

The snapshot header also carries optional `schema_features` (features present in
the stream), `language_versions` (parser/grammar versions), and `completeness`
(coverage by language and relation type).

Relation vocabulary:

- `DEFINES`
- `CONTAINS`
- `IMPORTS`
- `CALLS` — includes JSX and TSX renders from the enclosing symbol to the
  component declaration. `render_site` evidence identifies the opening tag.
  Direct recursion is an edge. A function that calls itself gets one `CALLS`
  edge from itself to itself, marked as recursive. A self-call is a real
  dependency: changing the function's contract changes its own call. The
  mark is a first evidence item of kind `recursive` (kept in every profile
  that emits the edge; C emits it in the full profile only)
  and the reason `direct recursion: call expression resolved to the caller
  itself`; the edge is `exact` at confidence 0.92, like any same-file call.
  A component that renders itself (a JSX, Svelte or Astro tag naming the
  enclosing component) carries the same mark first, ahead of its
  `render_site` evidence. A consumer that reads relations without evidence
  (the store's `brain_relations_v1` and `brain_reverse_relations_v1` views)
  identifies the edge by a call type with `from_id = to_id`, which the mark
  always accompanies.
  The engine emits it only where the call can bind to nothing else: the
  call lies in the body, below the line of the declaration's name and
  outside any declaration nested in the function, it is a call (not a
  callback argument) without a qualifier (`a::f`, `a->f`, `a.f`), the
  function is the only declaration of that name in its file, and no import,
  parameter or nested scope shadows the name (the name appears in the
  header only once, so a C function pointer parameter `int f(int (*f)(int))`
  counts too), a Python module uses the name
  nowhere other than as a callee (`f = g` or `f = deco(f)` anywhere in the
  file leaves the call undecided), a C function is not in a header (a C++
  overload declared there without a body could take the call), and the
  body uses the name only in calls (a local binding such as `f := other`, an assignment or a
  value reference leaves the call undecided). The body starts where the
  syntax tree's body node starts, so a one-line body qualifies. Only a
  function of C, Go, Python or Rust qualifies, languages in which no
  same-named declaration elsewhere can take a bare call. A method gets no
  edge (a bare call can bind to an overload its class inherits, and
  `this.f()` or `self.f()` can reach an override), nor does a C++ member
  defined out of line or a function of a language that overloads or
  redefines functions (C++, Kotlin, Swift, Scala, Ruby and the others). C emits the edge in the full profile only, the only
  one that scans C calls. JavaScript and TypeScript get none: a function
  declaration can be reassigned anywhere in its scope. OCaml, Julia,
  PHP and Elixir get none: their own resolvers record no local bindings
  to tell a self-call from a shadowing one.

  In F#, the scanner filters calls such as `down n` against a set of
  parameter and local value names collected across the whole block.
  A later `let down = id` can therefore hide an earlier call from the
  scanner. It cannot tell which binding is visible at each use. The
  resolver skips the caller's name even for a recursive call such as
  `down (n - 1)` inside `let rec down n = ...`.

  In Erlang, the resolver records each function's arity but drops the
  argument count at call sites. In both fast and full profiles it
  excludes the caller, so a recursive `walk/1` gets no self-edge. A call from
  `sum/1` to `sum/2` is an ordinary call. When `sum/2` calls itself
  with two arguments, the resolver can report a spurious `exact` edge
  back to `sum/1`.

  Erlang variables cannot shadow named functions. In
  `invoke(Invoke, X) -> Invoke(done, X).`, the variable `Invoke` holds
  a function. When `run/1` calls `invoke(fun invoke/2, X)`, the call
  through `Invoke` is recursive. The scanner records the named call
  from `run/1` but skips the variable call.

  The Haskell resolver omits self-edges. It collects names from the
  equation head and some local bindings in one set for the whole
  equation. It cannot tell which binding a particular use refers to.
  In `apply apply x = apply x`, the call uses the parameter. In
  `local x = let local = id in local x`, it uses the local binding.
  The resolver excludes the caller as a target even for a genuine
  recursive call such as `count (n - 1)` inside `count`. Another
  function in the same file can still call `count`.

  A recursive edge never counts as a caller or a dependent. `impact`, `risk` and
  `neighbors` report the same counts as without it, and a recursive function
  with no other caller still reports that it has none. A single-function
  cycle is never reported as a cycle, and search ranking ignores the edge.
  The edge is listed by `edges`, `snapshot` and the other relation streams;
  `context` spends none of its relation slots on it.
  Mutual recursion stays two ordinary edges and counts as usual.

  | Language | Direct recursion |
  |---|---|
  | C | edge for a free function outside headers, full profile only (the fast profile scans no C calls) |
  | Go, Python, Rust | edge for a free function |
  | JSX, Svelte, Astro, Vue components | edge for a component rendering itself |
  | JavaScript, TypeScript | no edge, because a function declaration can be reassigned anywhere in its scope and the scopes do not record a shadowing `const` |
  | Methods in every language | no edge, because a bare or `this`/`self` call can reach an inherited overload or an override |
  | C++, C#, Java, Kotlin, Swift, Scala, Dart, Ruby | no edge, because the language overloads or redefines functions and the resolver cannot see every binding of the name |
  | Haskell | no edge, because the resolver tracks names without resolving the scope of each use |
  | F# | no edge, because the scanner filters bound names across a block without resolving each use |
  | Erlang | no edge, because the resolver cannot distinguish calls to the same name at different arities and does not follow calls through variables |
  | OCaml, Julia, PHP, Elixir | no edge, because their resolvers record no local bindings to tell a self-call from a shadowing one |
  | Every other language | no edge, because the resolver cannot be certain the call binds to the caller |
- `CONSTRUCTS` — a call expression or a [Go composite literal](language-support.md#go-composite-literals)
  constructs a known type.
- `EXTENDS` — class extends class, interface extends interface, Rust supertrait.
- `INHERITS` — normalized inheritance edge emitted alongside language-specific
  `EXTENDS` or `IMPLEMENTS` facts where applicable. A Kotlin class supertype
  written without a constructor call takes `EXTENDS` or `IMPLEMENTS` from the
  declaration its imports, aliases included, or its package make visible, or
  from every same-named candidate when they agree; otherwise `INHERITS` alone
  names the unresolved supertype and its reason says the kind is undetermined.
- `IMPLEMENTS` — class implements interface, Rust `impl Trait for Type`,
  or a Go type satisfies a named interface.
- `OVERRIDES` — a method that redefines a same-named method on a resolved
  supertype (derived from EXTENDS/IMPLEMENTS; only when both the supertype and
  its methods are known local symbols).
- `READS_FIELD` / `WRITES_FIELD` / `ACCESSES` — a function/method reads, writes
  (assignment target), or takes the address of a field. The `receiver.field`
  access is resolved to a known local field via the receiver's type (this/self,
  a Go method receiver variable, or a constructor-assigned local). For Python
  the receiver can also be an annotated name or another expression whose class
  is known, and the field can belong to a base class in the repository. Accesses with
  an unresolved/dynamic receiver, or to a name that is not a known field, are
  skipped — no guessed edges. Bare implicit-`this` access (no `receiver.`) is
  not resolved in this pass. In full-profile snapshots `READS_FIELD` also
  records a read of a constant: a top-level `const` in Go, JavaScript or
  TypeScript (by bare name in its own package or module, through an import or
  re-exporting barrel, or as `pkg.Name` and `ns.Name`), a Java `static final`
  or C# `const` or `static readonly` field (as `Owner.NAME` or bare inside the
  owner), and a PHP class constant (`Owner::NAME`, `self::NAME`). A local or
  parameter of the same name hides the constant, and an ambiguous name is
  skipped.
- `X-ENTIRE:REFERENCES` — in fast and full profiles, JavaScript and TypeScript
  functions, methods and files can use functions as values. The same rules
  apply to Vue, Svelte and Astro scripts. Top-level references belong to
  the component when present, just like top-level calls.
  A bare name can refer to a local
  function declaration, an arrow or function expression bound to a local
  variable, a top-level or imported function, or a unique classic-script global.
  This includes arguments, object values and shorthand properties, variable
  initializers, assignments, array elements, returns and `??` defaults.
  ES imports and destructured CommonJS requires can reach JavaScript and
  TypeScript functions. Export lists and direct CommonJS export assignments
  alone do not count. Only classic JavaScript scripts use the global fallback.
  Local bindings hide outer functions. The resolver skips dynamic property
  targets. Calling the same function separately still produces `CALLS`.

  In full snapshots, Python resolves bare functions and explicit imports,
  including module attributes such as `helpers.transform`, in arguments,
  defaults, assignments, return values and collection entries. The resolver
  follows lexical bindings and package re-exports. A shadowing parameter or
  reassignment can hide the original function. A module-level reference
  starts at the file.

  In the full profile, a Go function passes a method value as an argument,
  or a package variable initializer references a function value. The source
  of an initializer reference is its file. The resolver requires a unique
  target and a known receiver type for methods. It supports one declared
  field in the selector and skips ambiguous bindings and indirect calls.
- `X-ENTIRE:CONTRACT_REFERENCE` — a Rattle function names a definition in a
  contract clause such as `requires` or `ensures`.
- `X-ENTIRE:PROOF_REFERENCE` — a Rattle function names a definition in a
  `prove!` expression. Neither contracts nor proofs count as runtime calls.
- `X-ENTIRE:GHOST_USE` — a Rattle ghost declaration uses a definition, or a
  specification uses a ghost binding. The latter can also have a contract
  or proof reference. All three relations require a unique lexical binding
  in the same file.
- `USES_TYPE` — a Go file references a type in a package variable initializer,
  or a function/method references a local type in its signature
  (resolved against known type symbols, so primitives and library types are
  excluded). In full-profile snapshots a type also uses the type of each of
  its fields, from the holding type to the field type: field and property
  symbols, PHP typed and promoted properties, Python class-body annotations,
  Dart and Scala fields, Scala class parameters, and Rust tuple-struct,
  Rust enum-variant and Swift enum-case payloads. Type arguments in a type's
  header (`class Tests : IClassFixture<App>`) count too. An annotation or
  attribute (Java, Kotlin, C#, PHP, Dart, Scala, Groovy) relates the
  declaration it marks to the annotation type, including a Java
  `@interface`, which the Rust engine emits as a symbol of kind
  `annotation` (search never ranks that kind, see `search_excluded.go`); a TypeScript decorator, and a Python
  decorator written without a call, do the same, as `CALLS` when the
  decorator is a function. A Python decorator factory call, `@register("x")`,
  stays a call from the module. Class
  literals (`X.class`, `X::class`), PHP `instanceof`, `catch` types and
  `X::CONST` or `X::$static` access, and C# `typeof(X)` and type arguments in
  code (`Get<X>()`, `new List<X>()`) relate the enclosing declaration. In full-profile Rust snapshots, a SQL table, view or routine
  also uses this edge for a referenced table or a view it reads. The file owns standalone
  statements. Evidence distinguishes foreign keys (`sql_foreign_key`),
  reads (`sql_read`) and writes (`sql_write`). A unique schema definition
  takes precedence over migration copies. Ambiguous targets are skipped.
  A local common table expression, including one defined with `VALUES`,
  shadows an unqualified read within its scope. Only tests and fixtures
  can use a declaration found solely in test or fixture files, including
  `*_test.sql` and `*_spec.sql`. Reads prefer production declarations.
  For both inline and `ALTER TABLE` foreign keys, the constraint's file
  determines where to look up both tables. Tests and fixtures use only
  test and fixture tables. Production constraints use only production
  tables. A view cannot be a foreign key target.
  Ruby query literals use the same read and write evidence. A literal
  `self.table_name` assignment adds `orm_table` evidence from the class.
  See [Ruby SQL and HTTP dependencies](language-support.md#ruby-sql-and-http-dependencies).
  In full-profile TypeScript snapshots, the Rust engine uses `signature`
  evidence for callable annotations and `body` evidence for references
  inside the callable, including local annotations, casts, type arguments
  and constructions. If both refer to the same target, the signature takes
  precedence. The Go rollback engine does not emit this body evidence.
- `PARAM_TYPE` / `RETURNS_TYPE` — a function/method references a local type in
  parameter or return position. These positional edges are emitted only when the
  parser captured enough signature text to classify the reference.
- `HANDLES_ROUTE` — a handler registers an HTTP route (path on a line carrying
  routing context: a verb/route method call or mapping decorator).
  A Go route whose router is served under a prefix the source does not show
  (a struct field holding a router, a `*fiber.App` or `*chi.Mux` parameter, a
  `ServeMux` handed to a wrapper such as `otelhttp.NewHandler`) is emitted with
  the path relative to that router, confidence lowered by 0.2 (0.66 named
  handler, 0.5 enclosing symbol), `resolution: pattern` and a
  `ROUTE_PREFIX_UNRESOLVED` warning code; it is not matched to `HTTP_CALLS`. A
  router the source shows being rewritten (`http.StripPrefix`, rewrite
  middleware, a stripping helper) or mounted where the prefix cannot be
  composed is omitted.
  Go receiver writes and address escapes follow lexical bindings: a shadowing
  local or closure parameter does not invalidate an outer router with the same
  name. If the route walk exhausts its work budget, registrations for that file
  are omitted and `E_GO_ROUTE_BUDGET_EXCEEDED` reports the completeness loss.
  Route masking shares that budget and masks the whole file on exhaustion.
  Wrapped `Mount` arguments make nested router placement unknown. Losing a
  captured middleware value's identity preserves evidence that it may rewrite
  paths, so escaped or reassigned closures cannot invent bare routes.
  The Rust engine shares Go declarations only between files in the same
  directory with the same `package` clause. Imports stay local to their
  file. Malformed files do not contribute package declarations. A package
  router, a struct field, a string constant or an unwritten string variable
  can supply the receiver or path in another file. An undeclared name does
  not establish a root router. A static `Mount` of a chi or Fiber router
  returned by a sibling function or method composes its prefix with the
  registrations on that returned instance. If a factory parameter supplies
  middleware, a stripping or unresolved argument suppresses that call's
  expansion. Other calls of the same factory keep their own prefixes.
  Same-file factory mounts alone do not establish a prefix.
  Expansion limits discard the affected mount
  and report `E_GO_ROUTE_BUDGET_EXCEEDED` on the caller.
  Each file has one budget for its declaration scan and scope walk.
  If a file exceeds its budget, the resolver discards the partial walk
  and retries the remaining files together. It suppresses routes that depend
  on shared routers, fields or mutable paths the omitted file may change.
  Only propagation across files shares unused steps. If the resolver cannot
  finish safely, it masks each affected file and reports the loss.
  In `ListenAndServe(addr, wrap(mux))`, the ServeMux's routes remain
  unplaced unless the wrapper is known to rewrite paths. A mux passed
  directly to `Handle` receives the full path and keeps its own patterns.
  When `Handle` installs a mux through one or more wrappers, only the outer
  registration has a known path.
  A resolved named handler owns `HANDLES_ROUTE` and receives a `CALLS`
  relation from the registering function. The `go_route_handler_call`
  evidence spans the registration in the calling file. Lookups use its
  opening line even when the handler is passed by alias. Resolution is
  `exact` in the same file and `package` across files. The route cache
  fingerprints each package's paths, contents and handler symbols so a
  sibling edit invalidates the registrations in that package.
- `HANDLES_GRPC` / `HANDLES_GRAPHQL` / `HANDLES_TRPC` — service boundary edges
  from protobuf RPC declarations, GraphQL operation literals, JS/TS GraphQL
  resolver-map fields and modular resolver root objects (`Query`, `Mutation`,
  `Subscription`), GraphQL schema root fields, and tRPC procedure declarations
  to stable external endpoint nodes. In Go, the scanner looks inside indexed
  symbol bodies for a literal first argument to `graphql.NewRequest` or a
  string with `#graphql` on its first line. It matches the spelling of the
  selector without resolving imports. Aliased constructors, computed strings
  and standalone package-level constants are outside this heuristic.
- `HTTP_CALLS` — an outbound HTTP client call (fetch/axios/requests/httpx/http
  client) to a path. Client calls and route registrations to the same path
  share an `external:route:<path>` node, enabling client-to-route matching. When
  that static route has a local handler/boundary in the snapshot, the provider
  also emits a direct pattern-resolved `CALLS` edge from the client symbol to
  that handler/boundary symbol.
  In Ruby, `fetch` requires a client receiver. Environment, hash and cache
  lookups yield no request even when the key is a URL.
  A desktop bridge call is the same kind of crossing without a path: in the
  full profile, a JavaScript or TypeScript `invoke("name", ...)` gets an
  `exact` `CALLS` edge (confidence 0.9, evidence `desktop_command_match`
  naming the command) to the Rust function marked `#[tauri::command]` (or a
  bare `#[command]` after `use tauri::command;`) whose name is `name`. A
  `rename = "other"` argument gives the command the literal name `other`.
  The engine reads both ends from the syntax tree and binds only when the
  name is a plain string literal, `invoke` is imported by name from
  `@tauri-apps/api/core` (or `@tauri-apps/api/tauri`) and written nowhere
  else in the file but as the callee, and exactly one command function of
  that name exists in the repository. A computed name or rename, a name two
  commands share, and an `invoke` imported from anywhere else bind nothing;
  nor does a command of a crate whose code (not a comment or a string)
  names the plugin builder, since a plugin serves its commands under its own
  prefix. A call is the innermost function's whose source bytes hold it, or
  the file's own when it lies outside every function.

  In the full profile, JavaScript and TypeScript `fetch(url[, init])` and
  `axios.<verb>(url)` calls are also read from the parse tree, and the pass
  only adds edges (evidence kind `frontend_route_match`), never changing
  the shared-endpoint join above or repeating a pair it already relates.
  It adds one only when the client is certain (a `fetch` the file does not
  bind, or `axios` default-imported from the client package in a file that
  writes no `baseURL`, `defaults` or `create`), the method is the init
  object's plain literal `method: "X"` property or absent (GET; a getter, a method or a computed key gives none), the `fetch` init (its second argument) and the `axios` config (second for get and delete, third for post, put and patch; the body before it may be anything) are object literals written in place with plain keys only, no config key being `baseURL`, `url`, `params` or `transformRequest`, no argument follows them and none is a spread, a request outside every function being the file's own, as other module-level calls are, the path is literal apart from
  at most one interpolated segment, a name in it is a `const` string
  declared once in the same file, and exactly one route in the repository
  may serve that method and path: every route any scan found counts,
  literal or parameterised, with or without a known method, and a literal
  route segment counts as one an interpolated segment may name. The route
  must be registered on a file-level `const` initialised by `express()`
  with a plain handler name, declared without `export`; an app named
  anywhere but as its declaration or the receiver of a called member
  (passed to `use`, exported, handed on), and every
  route of a file with a `use` that takes a path prefix, give none. A URL
  naming a host gives none.
- `EMITS` / `LISTENS_ON` — pub/sub and event-emitter calls
  (`emit`/`publish`/`dispatch` and `on`/`subscribe`/`addEventListener`). Emitter
  and listener of the same name share an `external:channel:<name>` node. In Vue
  templates, static `@event` and `v-on:event` listeners on custom tags yield
  `LISTENS_ON` from the enclosing component. Dynamic names and `.native`
  listeners are excluded. A literal `$emit('saved')` in a handler yields
  `EMITS` from that component. A GDScript signal connected to a method of the
  connecting script yields `LISTENS_ON` from that method to the signal
  declaration in the full profile. Weak naming patterns carry confidence 0.6
  and a `WEAK_PATTERN` code.
- `HANDLES_TOOL`
- `RESOURCE_DEPENDS_ON` — a Terraform/HCL block (resource/module) that
  references another block (e.g. `aws_vpc.main.id`, `var.cidr`) depends on it.
  Blocks are indexed by their referenceable name and references resolve only
  within the module directory that declares them; `local.NAME` resolves to the
  `locals` block declaring `NAME`. Modules connect only through a `module`
  block with a local (`./`, `../`) source: its arguments depend on the child's
  variables, and `module.NAME.OUT` depends on the child's output. Names declared
  twice in one module, and remote module sources, get no edge; `override.tf`
  and `*_override.tf` files declare nothing of their own.
  In Terraform `.tf` files the Rust engine also links each reading block to
  each distinct resource or data source attribute it reads. For example,
  `aws_vpc.main.id` in the root module adds a dependency on
  `external:config:terraform:attribute:.:aws_vpc.main.id` alongside the block
  dependency. The module directory replaces `.` in a subdirectory. The
  target names the first attribute after the instance selector, including
  provider-computed attributes. It requires a unique block in the same
  module. `resource.aws_vpc.main.id` and `aws_vpc.main.id` link to the
  same block and attribute. A whole-resource reference links only to the
  block. In a resource or data source lifecycle postcondition,
  `self.id` reads the enclosing instance's `id`. A resource's provisioner
  and connection blocks also bind `self`. Other contexts, including
  preconditions, do not. In an override file, `self` requires a unique
  original declaration of that address in the same module.
  Dynamic iterators shadow resource names inside `labels` and `content`,
  leaving `for_each` in the outer scope. Both block and attribute links
  follow these expression scopes and ignore comments and literal text.
  A syntax error in a block body preserves links for complete arguments.
  If the parser recovers only a resource or data source header, it still
  counts for duplicate detection but cannot supply a target. An incomplete
  selector produces no dependency even when a comment separates the
  selector from its receiver. The file retains its parse diagnostic.
  Full-profile `terraform_attribute` evidence locates the read.
  Plain `.hcl` files add no Terraform attribute dependencies.
  In `build.gradle` and `build.gradle.kts`, literal project dependencies link
  the build files of modules included by the nearest Gradle settings file,
  using the default directory layout. A leading colon selects the build root.
  Other paths start at the declaring module. Competing settings scripts
  suppress project links. Projects with overridden directories are excluded.
  Literal `tasks.register` declarations
  define `task` symbols. Their `dependsOn` edges target local task symbols or
  module-scoped external config nodes for names such as `compileJava`.
  Qualified task paths containing a colon are skipped. The root module uses
  `.` as its external task namespace. The provider neither runs Gradle nor
  resolves library coordinates.
- `CONFIGURES` — configuration artifacts point at stable external config nodes:
  HCL blocks, Dockerfile stages, Kubernetes-looking YAML sections, and GitHub
  Actions workflow jobs, Kustomize sections, common JSON/TOML/XML project
  configuration, and Make targets. Gradle build files point to
  `external:config:gradle:plugin:<id>` for applied literal plugin IDs.
  In the Rust engine, an unqualified XML `mapper` defines a `statement` symbol
  for a direct, unqualified `select`, `insert`, `update` or `delete` child
  when the literal `namespace` consists of one or more dot-separated Java
  identifiers and the literal `id` is a single Java identifier. For example,
  `byKey` qualifies and `by-key` does not. The qualified name joins the
  namespace and id, preserving the exact spelling of combining marks.
  In fast and full profiles, `CONFIGURES` links the statement to the
  matching abstract method declared directly on a top-level Java interface.
  The namespace must match the declared package and interface exactly.
  A bare interface name matches only the default package. Duplicate types,
  overloaded methods, nested tags and dynamic names yield no link.
  Syntax-only retains the statement symbols. Generic XML element records
  remain available in every profile. The reader accepts numeric character
  references and the five predefined XML entities in attributes. An invalid
  or unresolved reference in any mapper attribute, including on a nested tag,
  reports `E_PARSE_ERROR` and omits all statements in that file. The reader
  never fetches a DTD or expands document-defined entities.
- `DATA_FLOWS` — high-confidence local return-flow edge from a callee to a
  caller when a callable returns the result of another resolved callable, plus
  direct, branch, conditional/fallback, and expression-assigned local
  assignment-then-return cases, plus
  conservative local caller-to-callee forwarding for exact/import-resolved
  parameter, alias, destructured alias, object-field/object-literal, and
  collection-element cases.
- `ASYNC_CALLS` — async call-site edge for language-level async constructs such
  as Go `go` statements, JavaScript/TypeScript/Python `await`, and common
  spawn/promise patterns when the target resolves to a known symbol.
- `FILE_CHANGES_WITH` — bounded local git co-change edge between files that
  repeatedly changed together in recent history. When that history cannot be
  read (for example a partial clone whose history needs a missing blob for
  rename detection), the snapshot has none of these edges and says so with a
  `W_COCHANGE_HISTORY_UNAVAILABLE` warning carrying Git's reason, so an empty
  co-change answer reads as unknown rather than uncoupled.
- `TESTS` — `to_id` identifies the subject symbol. Consumers must resolve
  `from_id` against both symbol and file records.
  - With `test_name` evidence, `from_id` identifies a test function or method
    whose name maps to a non-test function, method or type
    (`TestFoo`/`testFoo` → `Foo`, `test_foo` → `foo`, `FooTest`/`FooSpec` → `Foo`).
  - For Jest and Vitest, `from_id` identifies the spec file for both inline
    and named callbacks. The provider emits one `import_resolved` edge per
    spec file and resolved subject. The `test_call` evidence points to the
    line where the callback exercises the imported subject.
  - With `test_import_call` evidence (full profile), `from_id` identifies a
    test function or method in a conventional test file: one named like a
    test, or one a test marker makes a test whatever its name (an annotation
    `@Test`, `@ParameterizedTest`, `@RepeatedTest`, `@TestFactory` or
    `@TestTemplate` on a Java or Kotlin method; an attribute `Test`,
    `TestMethod`, `DataTestMethod`, `Fact`, `Theory`, `TestCase` or
    `TestCaseSource` on a C# method, with or without the `Attribute`
    suffix; a test attribute on a Rust function, `#[test]` or a runtime's
    `#[...::test]`, `#[rstest]`, `#[test_case]`; a decorator `istest` or
    `test` on a Python function), each matched by the last segment of its
    name. `to_id` is a
    symbol of a file that is not a test file. The test calls it through an
    import the engine resolved (an `import_resolved` call), or a Go test
    calls it in its own package (a `package` call), either itself (detail
    `direct`) or through a helper of its own file that it calls (detail
    `helper`); the relation takes the call's resolution. Names need not match. Only resolved calls count: a name
    in a string or a comment, or a call resolved by name only, links nothing.
    The call's own evidence follows. A pair the naming convention already
    relates keeps its `test_name` relation unchanged. A test file is one the
    host's conventional test-path rule names; the engine keeps one copy of
    that rule for these links and the spec passes.
  - With `test_name` evidence, a name links a test only to code of its own
    language family (C, C++, Objective-C and CUDA; the JVM languages;
    the .NET languages; JavaScript, TypeScript and the component formats),
    to native C, C++ or CUDA code (a harness of any language can exercise it
    through an extension or a binary), or to code its file imports under
    that name. It never links a test to a same-named symbol of any other
    language: a Python test is not linked to a Go or Swift function, nor a
    C test to a Go, Python or Swift one.
- `SIMILAR_TO` — near-duplicate symbol bodies, found by MinHash+LSH over
  normalized function/method bodies. Tiny bodies are suppressed and only pairs
  above an estimated-Jaccard threshold are emitted, with the estimate as
  confidence. Local-only; advertised as the `near_clone_detection` feature.

`EXTENDS`/`IMPLEMENTS` are extracted from class/interface headers (Java,
TypeScript, JavaScript, C#, PHP, Python) and from Rust impl/supertrait syntax,
resolved to a local type symbol when one exists or an external `type` endpoint
otherwise. C# cannot syntactically separate a base class from interfaces, so it
uses the `I<Upper>` naming heuristic at lower confidence. Per-language support
is reported in `capabilities` under `relation_support_by_language`.

### Go method sets and receiver calls

In the full profile, the provider compares the signatures of every explicit
method of a nonempty named Go interface with methods declared on a concrete
type in the repository. Unexported methods must belong to the same package.
An inferred `IMPLEMENTS` edge (confidence 0.85) runs from the concrete type to
the interface. Its `method_set` evidence names `T` when values satisfy the
interface and `*T` when any required method needs a pointer. Both share the
existing type symbol.

An interface call keeps its edge to the requirement. With one to eight matching
types, it also gets a `CALLS` candidate per implementing method at confidence
at most 0.7. Candidates are considered in file, line and symbol ID order.
Above eight matches the call stays on the requirement alone. The cap does
not truncate `IMPLEMENTS` edges.

Receiver inference follows named fields, package variables, conversions,
composite literals and functions or methods with a single declared result.
A value temporary cannot call a pointer method directly. An addressable
local can. Closures inherit outer bindings and may shadow them. The resolver
checks one level of promotion through embedded fields. Ties and unresolved
field paths yield no inferred target. These edges use `type_inferred` and
`call_site` evidence. The walk stops at expression depth 16 or closure depth
64. Functions without a syntax plan retain the source-based receiver and
import passes.

The provider recognizes methods on an explicitly named generic receiver but
does not instantiate type arguments, track function values or predict the
runtime type. It skips interfaces with embedded requirements or type sets
to avoid matching only part of a contract. Promoted methods do not count
toward the explicit method set used for `IMPLEMENTS`.

Relation extraction continues to grow. Remaining known expansion areas are
deeper fallback-format semantics and deeper flow analysis; the current contract
already emits positional type, field-access, async, service-boundary,
configuration, high-confidence direct, assigned, branch-assigned, and simple
conditional/fallback return-flow plus expression assignment-then-return flow,
bounded co-change edges, and lightweight inventory for common web/document/
config formats.

## Warnings And Partial Failures

Warnings and partial failures must be machine-readable. Free-form strings are
allowed as human detail, but every warning needs:

- stable code
- severity
- file path when applicable
- effect on semantic completeness
- effect scope (`file` or `snapshot`, schema 1.6): whether what the diagnostic
  says may be missing is confined to the file it names; see
  [snapshot format](snapshot-format.md#diagnostic-effect-scope-schema-16)
- optional human detail

One parser failure should not fail a whole-repo snapshot. The provider should
emit partial failures and continue where possible.

Impact-sensitive consumers need parse-failure thresholds, so `entire-graph` should
report enough aggregate stats to classify downstream reports as `ok`,
`degraded`, or `unsafe`.

The header declares applicable families skipped by the selected profile in
`skipped_relation_families` (see [Indexing profiles](#indexing-profiles)).
A file that cannot be parsed or read emits a machine-readable partial failure. The
provider applies a per-file parser input cap to avoid pathological generated
files dominating large-repo runs. Files above the cap still emit file records,
but symbol parsing is skipped and an `E_FILE_TOO_LARGE` partial failure is
reported.

After a Python or Rust syntax error, the parser can recover declarations that the
original tree lost. It retries at a declaration token inside an error node
at the same or lower indentation. The retry must parse cleanly, preserve
every original declaration and its source range, and add at least one
declaration. Only the added symbols carry
`"recovered": true` (an optional trailing `true` in a compact symbol row).
Locations and hashes refer to the original file. The original `E_PARSE_ERROR`
still counts toward graph health after a successful retry. The original
tree also supplies imports and call sites, including those between the syntax
error and the next declaration.

Python and Rust share each file's parser time budget between the first
parse and the retry. Tree walks and masking do not consume that budget.
If no declaration qualifies for a retry, the original syntax error stands
on its own. If a retry would exceed the budget or times out, the worker
keeps the original declarations and syntax error. An additional
`E_PARSE_TIMEOUT` stays with the cached partial result. A worker
may retry the file alone if the first parse timed out before returning a tree.

Rust can wrap complete items in the same error as a broken initializer.
The parser keeps that prefix and retries once. It recognizes item starts
such as `fn`, `struct` and `impl`, including
keywords parsed as identifier leaves. The new tree supplies method ownership.
Strings, comments and macro token trees do not supply declaration boundaries.

Other grammars need separate
declaration and scope checks before enabling it. In samples with an unclosed
initializer followed by a function and a type with a method, the bundled
grammars produced these leaves:

| Grammar | What survived inside the error | Why the retry needs more checks |
| --- | --- | --- |
| Go | `func` and `type` (an identifier) | Methods use receivers and can follow a separate type declaration. |
| PHP | `function` and `class` | A method can start with a visibility modifier before `function`. |
| Java | The first `void` return type | The nested `class` was outside the error. The retry must preserve the enclosing class. |
| C# | The first `void` predefined type | The nested `class` was outside the error. A return type alone does not establish a method boundary. |
| Ruby | `class` as an identifier | The first `def` was outside the error. |
| Kotlin | `fun` and `class` (a simple identifier) | A retry must distinguish named declarations from anonymous functions and preserve class scope. |

A grammar that lags its language is not a malformed file. When the bundled
tree-sitter Go grammar recovers a file from errors but `go/parser` accepts the
same bytes (Go 1.26's `new(expr)` is the known case), the file is valid Go, and
the provider reports a `W_GO_GRAMMAR_GAP` warning naming it instead of an
`E_PARSE_ERROR` partial failure. The warning does not count against
completeness; its effect says that facts inside the construct the grammar could
not parse may be missing. The same decision reaches the snapshot, search and
`diff` paths, including the `diff` dependents scan. Go that `go/parser` rejects
keeps `E_PARSE_ERROR`. So does valid Go whose recovery lost a declaration: when
`go/parser` finds a top-level function, method or defined type the recovered
tree has no symbol for, a fact is known to be missing, so the file stays a
counted `E_PARSE_ERROR` partial failure whose `detail` names what was lost.

## Git Subprocess Configuration Boundary

Every production Git subprocess must discard inherited repository-selection,
command-scope configuration injection, attribute-source and pathspec-control
variables, `GIT_TRACE*` output targets, and Git for Windows'
`GIT_REDIRECT_*` standard-stream targets. `GIT_TEXTDOMAINDIR` is also discarded
because Git probes that directory during startup. Those variables can otherwise
make Git open arbitrary paths or sockets, including UNC targets, or override the
explicit path and attribute semantics of machine-readable commands. Inherited
global and system Git configuration is disabled. To preserve intentionally
shared or foreign-owned repositories, protected command-scope `safe.directory`
entries authorize only the selected command directory and its ancestors: the
exact candidates Git can discover while walking upward from that directory.
The provider never uses the unrestricted `safe.directory=*` exception.
Repository-local configuration remains available for structural settings
required to read the selected repository, but the bounded metadata preflight
rejects active `[include]` and `[includeIf]` sections before Git starts,
including sections in `config.worktree` when `extensions.worktreeConfig`
enables it. The one exception is a single plain `[include]` in the repository
config whose `path` is a bare filename beside that config: the preflight opens
that file with the same rooted, regular-file, no-symlink and size checks, and
applies the same checks to its contents where Git reads them. Any other include
(a directory component, `~`, `%(prefix)/`, a second include, an include inside
the included file, `[includeIf]`, or a missing or unreadable file) is still
rejected. Git also reads the repository config directly during setup. The
preflight checks both `core.worktree` paths if the two reads disagree and
checks `config.worktree` if either read enables it.
It also detects active partial-clone/promisor
configuration: `extensions.partialClone`, a true `remote.*.promisor`, or any
`remote.*.partialCloneFilter`. Such a repository is admitted only when the Git
that runs in it is proven to honour the `GIT_NO_LAZY_FETCH=1` every provider
subprocess sets: Git 2.45.1 or newer, or the 2.39.4+, 2.40.2+, 2.41.1+,
2.42.2+, 2.43.4+ and 2.44.1+ backport lines of git/git@7b70e9efb18c, which check it in
`fetch_objects()` before any lazy fetch starts. A missing promised object then
fails locally and no fetch process is started. Every other release, including
2.45.0 (whose rename-detection prefetch ignores the variable), can start the
fetch and inspect a local or UNC promisor URL before applying the transport
deny-list, so partial clones are refused on it rather than weakening no-egress.
An unknown or unparseable Git version is refused.

Command-scope configuration must set selected-path `safe.directory` entries,
`core.fsmonitor=false`,
`log.showSignature=false`, `log.mailmap=false`, `submodule.recurse=false`,
`core.excludesFile=` and `core.attributesFile=`, and pin `diff.orderFile` to the
platform null device. Thus Git cannot connect to its configured fsmonitor daemon,
trigger log signature verification, consult configuration-derived external
ignore/attribute/mailmap/diff-order files, or make grep enter a nested submodule
checkout. Machine-readable grep calls also force no line numbers, columns,
color, or full-name rewriting so repository configuration cannot change their
record grammar. Working-tree snapshot caching remains disabled rather than
running Git's conversion-aware status machinery, which can execute configured
clean or process filters. In-repository `.gitignore`, `.git/info/exclude`,
per-worktree excludes, and `.gitattributes` remain available; only the
configuration-derived external files are neutralized.

Before the first worktree Git command that recursively enumerates untracked
content, the provider completes a bounded traversal beneath a held repository
root. The preflight never reads or resolves nested case-insensitive `.git`
markers and refuses Git enumeration when it encounters one, a traversable
redirect, a mount boundary, an unreadable directory, cancellation, or a
traversal ceiling. A nested marker routes to the existing bounded filesystem
fallback only after the full preflight proves that no other directory is a
mount or traversable redirect. Unreadable local subtrees retain the fallback's
warned omission while the preflight checks every other reachable directory.
Redirects, mount boundaries, cancellation, and traversal ceilings fail closed,
except that on Linux a directory that is itself a mount point is skipped without
being opened: Git enumeration is declined, the filesystem fallback prunes the
directory unread and reports `W_WALK_MOUNT_SKIPPED` (snapshot-scoped), source
reads at or below it are refused and every read opens its file refusing any
symlink or mount crossing on the way, neither repository-ignore accounting nor the
`.git` pointer sweep over pruned trees enters it, working-tree `git grep` is not
used, and Git-structured directories are excluded fail-closed because a `.git`
pointer inside the mount cannot be read. Only a mount that a fresh read of the
kernel's mount table names at the final component of a directory being opened,
and at no component before it, qualifies; anything else that crosses a mount
still fails closed.
Fallbacks selected by earlier Git failures pass through the same safety gate.
The provider exposes this filesystem-traversal gate to local consumers such as
`stats`, so a non-provider fallback cannot silently reintroduce mount traversal.

Implicit repository discovery is the sole ceiling-sensitive path. When
`GIT_CEILING_DIRECTORIES` is present, the CLI applies its usable absolute entries
in-process. Entries before Git's first empty-list marker are canonicalized with
the provider's same-volume guarded path walk; entries after it stay lexical.
The raw list is never passed to Git, because Git's own canonicalization could
probe an off-volume or UNC entry; a pre-marker entry that cannot be resolved by
the guarded walk therefore makes implicit discovery fail closed. Commands
operating on an already selected repository discard the ceiling with every
other inherited repository-selection variable.

## Listing And Memory Bounds

A snapshot's retained graph memory is set by the caller's limits, not by what
happens to be on disk. Discovery that must inspect more than the retained file
set for security and policy fidelity has separate fixed raw-input bounds. The
following bounds are enforced:

- **Per-file read cap** — the same limit as the parser input cap (`MaxParseBytes`,
  4 MiB by default). A file above it is never materialized in memory: its size,
  content hash and line count come from a constant-memory streamed digest, it
  emits a file record plus `E_FILE_TOO_LARGE`, and no consumer (including search
  preselection, which scans every listed file concurrently) can read it. Without
  this cap a repository's peak memory is set by its largest file, at twice that
  file's size per read.
- **Listing cap** — `MaxFiles` (200,000 by default, `ENTIRE_GRAPH_MAX_FILES`
  overrides; negative removes it). Truncation is deterministic in sorted path
  order and always reported as `W_FILE_LIMIT`, naming the real count, the limit
  and the override.
- **Cancellation** — a cancelled context, or a deadline on the caller's own
  context, stops `snapshot`, `symbols` and `edges` cooperatively: the parse and
  relation phases poll it, and so do the content reader they share, so work
  stops within one in-flight file read or parse per worker. A stopped run
  returns the context's error and never emits a summary record, so a consumer
  can tell a stopped stream from a complete one, and nothing it produced is
  cached or served to a later query.
  When SIGINT/SIGTERM caused the cancellation the CLI exits with status 130/143;
  a signal that races with a command that nevertheless completes keeps that
  success, and an independent command error keeps its own status. There is no
  wall-clock ceiling on indexing: a deadline that should bound a run belongs on
  the caller's context or a supervisor, and its expiry is an error, not a
  truncation.
- **Truncated snapshots are never cached** — every cache writer (the record
  cache's `ProviderRecordsCacheTransaction.Store` and all three search snapshot
  writers) refuses a snapshot carrying `E_ANALYSIS_BUDGET_EXCEEDED`, and the
  CLI says so on stderr. The checks live in the writers so a new call site
  cannot reintroduce the hole.
- **Git worktree discovery cap** — each index, eligible-worktree, or explicitly
  requested ignored-worktree listing accepts at most 1,000,000 raw
  NUL-delimited records and 256 MiB including delimiters. These listings must
  inspect paths beyond `MaxFiles` to find later git-directory evidence before
  retaining a deterministic prefix. Crossing either bound terminates Git and
  fails the listing explicitly rather than buffering attacker-sized output or
  retrying through another unbounded path.
- **Git metadata validation cap** — before a production Git subprocess starts,
  the resolved Git administrative directory, common directory, and every
  recursively discovered alternate object store are walked from held directory
  handles. The walk accepts at most 2,000,000 entries and 256 MiB of aggregate
  metadata-path bytes relative to the held resolver root, so its bound is
  independent of the checkout's absolute path prefix. It refuses mount points,
  off-volume redirects, and special files, except for Git's own fsmonitor daemon
  socket while fsmonitor is explicitly disabled for the subprocess; crossing
  either bound fails closed and refuses the subprocess rather than validating an
  incomplete metadata tree.
  Immediately adjacent cache/HEAD/source setup helpers may reuse one
  repository-bound validation receipt carried by their context; it is neither
  global nor persisted beyond that operation setup.
- **Listed-directory observation cap** — the git-directory exclusion pass
  retains at most 200,000 unique ancestor directories and 64 MiB of their path
  bytes. Crossing either cap fails the listing explicitly; it never continues
  with incomplete pointer evidence.
- **Filesystem-fallback discovery cap** — a fallback traversal accepts at most
  1,000,000 raw directory entries and 256 MiB of their repository-relative path
  bytes, and retains at most 200,000 directories and 64 MiB of directory paths.
  Directories are read in batches of 256 rather than materialized by an
  unbounded `ReadDir`. Crossing any bound fails explicitly before a partial
  listing can be returned.
- **`.git`-pointer sweep budget** — 20,000 admitted directories and 20,000
  inspected directory entries per working-tree listing
  (`ENTIRE_GRAPH_SWEEP_DIR_BUDGET` overrides; 0 or negative removes it). The
  sweep that looks for a suppressed `.git` pointer descends the roots Git
  collapsed, ignored trees included, so its size is set by content Git omits — a
  `node_modules`, a package store, a build cache — and without a bound one query
  is a whole-tree scan of it. The traversal stays beneath a held repository root,
  refuses symlinks, reparse points, and mount points (Linux uses `openat2`
  no-crossing resolution when available, with a bounded mount-table preflight
  plus held no-follow descriptors on older kernels), and reports a refused
  directory as `W_GITDIR_SWEEP_UNREADABLE_DIRECTORY` rather than following it.
  Rooted path-component work is capped at 16 times the configured directory
  budget. The budget is one ledger for the whole listing, so
  splitting one large ignored tree into many, or flattening it into arbitrarily
  many files, buys no extra allowance, and
  exhaustion is not silence: it records hidden evidence, which makes every
  observed directory carrying a git directory's structure an exclusion target,
  and it is reported as `W_GITDIR_SWEEP_BUDGET` (`W_GITDIR_SWEEP_CANCELLED` when
  the caller's context ended it). Running the ledger out therefore produces a
  WIDER exclusion than a completed sweep, never a narrower one.
- **Git directory-listing raw-output cap** — 2,000,000 raw NUL-delimited
  records or 64 MiB including delimiters, charged before non-directory
  filenames are discarded. A pattern-only ignore can otherwise make
  `git ls-files --directory` emit one record per ignored file without spending
  the directory ledger. Crossing either cap terminates Git, treats the listing
  as incomplete, and selects the fail-closed derived sweep.
- **Aggregate gitfile read cap** — 64 MiB of `.git` and `commondir` pointer bytes
  per working-tree listing. Individual `.git` files retain Git's 1 MiB fidelity
  limit and `commondir` retains a 64 KiB lexical window, but those per-file
  allowances cannot multiply by 20,000 observations. Exhaustion records hidden
  evidence and emits `W_GITDIR_POINTER_READ_BUDGET`.

The working-tree listing is Git's own view of the working tree (tracked files plus
untracked files no effective exclude rule covers). Repository-controlled exclude
sources Git applies — nested `.gitignore` files, `.git/info/exclude`, and
per-worktree excludes — therefore apply to the graph. Configuration-derived
`core.excludesFile` is neutralized at command scope and does not apply. A
filesystem walk that honours the ignore stack per directory is the fallback for a
tree Git cannot enumerate. That fallback conservatively retains ambiguous
vendored directories and emits `W_GIT_WORKTREE_FALLBACK`, because it cannot
reproduce every Git-only policy and excluded files can therefore be present.

## Capability Reporting

`entire graph capabilities --json` should report:

- supported file extensions
- supported languages
- parser versions
- supported relation types
- relation support per language (`relation_support_by_language`): the relation
  types extractable for each language. `DEFINES` and `CONTAINS` are structural
  for recognized semantic and inventory-only entries; deeper relations are
  listed only where their scanner or extractor exists.
- relation support per profile (`relation_support_by_profile`): the relation
  types each indexing profile emits (`full`, `fast`, `syntax-only`).
- languages with enum member reads (`enum_member_read_languages`). The
  selected engine lists each language for which the `full` profile emits
  `READS_FIELD` edges to individual enum members. For example, look for
  `PHP` to detect support for `Role::Viewer`. An empty list or a missing
  field means the provider advertises no such support.
- heuristic relation types (`heuristic_relation_types`): relations such as
  `HANDLES_ROUTE` and `HANDLES_TOOL` that are detected by file-path, body or
  name patterns rather than per-language grammar, so they are not attributed
  to a single language. (`HANDLES_TOOL` reads only the handler's name and
  signature, never its body text.)
- unsupported-but-detected language hints when available
- whether optional local-only features are available
- whether any feature would require network access

The current globally pattern-driven set is reported as
`heuristic_relation_types` (`HANDLES_ROUTE`, `HTTP_CALLS`, `EMITS`, `LISTENS_ON`, `HANDLES_TOOL`,
`SIMILAR_TO`, `TESTS`). A test keeps this list aligned with
`capabilities --json`.

## Tests

Required provider-side tests:

- Golden NDJSON tests for files, symbols, relations, warnings, and partial
  failures.
- Per-language parser fixtures.
- Schema compatibility tests.
- Capability output tests.
- Provider-absent and malformed-output tests at the integration boundary.
- Stable symbol ID tests across content edits.
- Move/rename tests that document known ID breakage or continuity.
- Relation extraction tests for the current relation vocabulary.
- Partial failure tests proving one bad file does not fail the whole snapshot.
- No-egress tests for provider operation.
- Performance smoke tests for medium repositories.
- Memory budget tests for cold snapshots.

## Current Foundation

Useful existing foundation:

- Go implementation.
- Isolated tree-sitter parser boundary.
- Parser-backed semantic support for 36 languages. The generated list lives in
  [language support](language-support.md), and `capabilities --json` is
  authoritative.
- Lightweight deterministic inventory support for 149 reported
  languages/filetypes, for 185 recognized names in total. Inventory-only entries emit file/symbol structure but do
  not claim call/type/data-flow analysis. The capabilities JSON exposes this
  distinction through `semantic_languages` and `inventory_only_languages`; see
  [language support](language-support.md) for the current generated matrix.
- Entity signature and body-hash comparison.
- Checkpoint-aware semantic diffs.

Current implemented foundation:

- Whole-repo NDJSON snapshot output with schema headers.
- Machine-readable provider capability and diagnostic commands.
- Stable `compound-v1` symbol IDs across ordinary body edits. A signature
  edit alone preserves a bare ID because it contains only the compound
  key. IDs with a signature suffix follow the overload rules above.
- File, symbol, external endpoint, and relation records.
- Stable warning and partial-failure records for unsupported files, syntax errors,
  missing `HEAD`, and explicit working-tree snapshots.

Remaining gaps:

- Relation extraction is still intentionally heuristic.
- Snapshot IDs change when their file path or qualified name changes. Semantic
  diffs reconcile high-confidence moves and renames at the documented `0.92`
  threshold and warn instead of guessing when candidates are ambiguous; weaker
  and duplicate-name cases remain limited.
- `IMPLEMENTS`, `EXTENDS`, `OVERRIDES`, `ACCESSES`, field-access,
  data-flow, service-boundary, config, and resource-dependency relation
  families are implemented for supported high-confidence cases, but they remain
  heuristic and not compiler/type-checker complete.
- Performance and memory budgets need larger benchmark coverage.
