# Snapshot format

This page is the canonical description of the NDJSON artifacts emitted by
`snapshot`, `symbols`, and `edges`, the compact snapshot variant, and the
schema compatibility rules consumers must follow. The schema contract itself
is [ADR 0001](adr/0001-ga-schema-contract.md).

## Schema versioning

Provider output uses `schema_version` in `major.minor` form.

- Consumers refuse unknown major versions.
- Consumers may ignore unknown fields within a supported major version.
- If the provider emits a newer supported-major minor version, consumers
  should warn that some facts may have been skipped.
- Unknown relation types should use an extension namespace, such as
  `X-provider-name:RELATION`.

Provider records are typed. Representative data records:

```json
{"record_type":"file","id":"gh/org/repo:file:internal/auth/token.go","path":"internal/auth/token.go","blob":"..."}
{"record_type":"external","id":"external:import:net/http","kind":"import","value":"net/http"}
{"record_type":"symbol","id":"...","kind":"function","name":"ValidateToken"}
{"record_type":"relation","from_id":"...","to_id":"...","type":"CALLS"}
```

Relation endpoints may point to file records, symbol records, or external
endpoint records. Consumers should ignore unknown record types within the
supported major schema version, and should not assume every relation target
is a symbol.

## Relation provenance (schema 1.4)

Schema 1.4 adds the optional `provenance` annotation to native relation JSON and
advertises `relation_provenance` in the snapshot header's `schema_features`.
Existing relation fields, endpoint IDs, and their meanings are unchanged.
Tolerant `1.x` readers ignore the new field; older artifacts may omit it.
The labels describe the extraction method, not a calibrated probability or a
promise that a target or behavior exists at runtime:

| Label | Derivation |
|---|---|
| `EXTRACTED` | A non-pattern relation resolved as `exact`, `full`, `resolved`, `import_resolved`, or `package`. Here `package` means a uniquely identified same-package target, not a package-wide guess. |
| `INFERRED` | A pattern-derived relation, or a non-pattern relation with `type_inferred` resolution. |
| `AMBIGUOUS` | Other resolutions, including name-only/external references, empty values, and unrecognized future values. |

Pattern-derived relation types are `HANDLES_ROUTE`, `HANDLES_GRPC`,
`HANDLES_GRAPHQL`, `HANDLES_TRPC`, `HTTP_CALLS`, `EMITS`, `LISTENS_ON`,
`HANDLES_TOOL`, `SIMILAR_TO`, and `TESTS`. They remain `INFERRED` even when the
target resolution is `exact`: resolving the target does not change how the
association was found. This classification is broader than
`capabilities.heuristic_relation_types`, which lists global, language-independent
passes. Protocol-specific RPC handlers remain in the per-language capability
matrix; provenance does not exempt them from those extraction guards.

`RelationRecord.MarshalJSON` derives the annotation from the final `type` and
`resolution` on each serialization. It does not store a mutable label on the Go
struct or trust a label supplied by an input artifact. Go callers use
`EdgeProvenance(relation.Type, relation.Resolution)` to obtain the same result.
Native `snapshot`, `edges`, cache replay, and decoded compact output therefore
share the same annotation. The compact v1 positional relation row is unchanged:
it stores the authoritative inputs and derives the annotation when re-exported
as native JSON. Older compact readers may omit this newly understood annotation.
SCIP remains a lossy navigation projection and does not encode relation
provenance, confidence, or resolution; use native or compact output when those
facts matter.

The schema minor bump selects new raw-record and search cache keys even when
provider version, source commit, and tree are unchanged. Older cache entries are
rebuilt rather than replayed without the new feature. Parser identity revision,
stable symbol IDs, and the persisted diff/checkpoint `Result` shape are unchanged.

### Confidence by resolution

Each relation's `confidence` is a fixed value chosen by the rule that produced
it, not a calibrated probability. One resolution covers many rules, so it spans
a range: `import_resolved`, for example, takes over a dozen values. Rank by
confidence within one relation type; do not read a threshold across types. The
range below is the lowest and highest value the fixture corpus records for each
resolution the Rust engine emits.

| Resolution | Lowest | Highest | Meaning |
| --- | --- | --- | --- |
| `exact` | 0.7 | 1 | The target was identified uniquely without an import, usually in the same file. Structural facts such as `DEFINES` and `CONTAINS` are `exact` at 1. |
| `import_resolved` | 0.7 | 1 | The target was found in another file through an import, module path or cross-file binding. |
| `import_external` | 0.78 | 0.78 | The call goes through an import whose target lies outside the repository; the endpoint is external. |
| `package` | 0.7 | 0.8 | The one matching target in the same package. |
| `type_inferred` | 0.7 | 0.9 | The target was chosen from an inferred receiver or value type. |
| `name_only` | 0.55 | 0.85 | Only the name matched; the target may be wrong, or external. |
| `pattern` | 0.65 | 1 | A pattern pass found the association (configuration keys, routes, similarity), whatever its target resolution. |

`TestConfidenceTableMatchesCorpus` in `internal/cli` fails when a resolution in
the corpus goldens has no row, a row names a resolution the corpus never
records, or a bound is not the corpus's lowest or highest value.

## Recovered declarations (schema 1.7)

The `symbol_recovery` feature in `schema_features` indicates support for
`"recovered": true` on symbol records. Only declarations added by a successful
retry carry the flag. The original parse failure still affects file health.
Source ranges and hashes use the original bytes.

## Diagnostic effect scope (schema 1.6)

Schema 1.6 adds the optional `effect_scope` field to every warning and partial
failure: in snapshot headers and summaries, in search, index and relation-verb
responses, and in the `warnings` of `diff`, `commit` and `checkpoint` results.
The snapshot header advertises it as `partial_failure_effect_scope` in
`schema_features`, and `capabilities --json` as
`optional_local_only_features.partial_failure_effect_scope: true`.

| Value | Meaning |
|---|---|
| `file` | The loss is confined to what the graph reads from `file_path`: symbols defined there, and relations that start or end at them, may be missing or partial. Every other file was read in full. |
| `snapshot` | No file bound: the diagnostic describes the run or the corpus (a narrowed corpus, a spent budget, a working-tree read, ...). Treat any fact as possibly affected. |

The value is a function of `code` and `file_path` alone
(`sem.DiagnosticEffectScope`): a code is `file` only when it is classified as
file-confined and the record names a file. Some snapshot-scoped codes name a
path anyway, as an example rather than a bound: the repo-ignore shortfalls,
`W_REPO_IGNORED_SOURCE`, `W_INDEX_POLICY_CHANGED` and `W_MOVE_AMBIGUOUS`. A
test fails when any code in the source has no classification. An absent field
means a producer older than 1.6: read it as unknown, not as `file`.

`effect_on_semantic_completeness` is unchanged and stays the human explanation.
The schema minor bump selects new raw-record and search cache keys, so entries
written without the field are rebuilt rather than replayed. Parser identity
revision and stable symbol IDs are unchanged; the persisted `Result` gains the
field on its `warnings` only.

### Coverage level in `query --format agent`

The `Coverage:` line (compact `!N` / `!D`) has two levels, decided by
`sem.PartialFailureAffectsCode`. It reads `degraded` when at least one partial
failure can have removed a code fact:

- its `effect_scope` is `snapshot` (a repo-ignore shortfall, a spent analysis
  budget), or
- it is confined to a source file, or to a file whose language cannot be
  resolved.

It reads `notice` when every failure is confined to a data, configuration or
documentation file (JSON, YAML, TOML, XML, Markdown and the like). "Source" is
the policy health accounting uses for `completeness.health`. There is no
percentage threshold: one syntax error in one source file gives `degraded`.
Every failure is still counted on the line and listed at either level.

Known gap, tracked as a follow-up: configuration formats are exempt as a
whole, including those in the semantic tier of `capabilities --json`. A parse
failure in a Terraform `.tf` file, a Compose or Kubernetes YAML manifest, or a
CUE file therefore gives `notice`, although the graph extracts resources and
relations from such files.

## Streaming NDJSON

The `snapshot`/`symbols`/`edges` commands stream records to stdout as they are
produced, so the stream does not hold full relation payloads, their evidence,
or file contents in memory. Peak memory is bounded by the symbol/index
metadata plus the relation dedup set, which holds one compact 64-bit key per
unique relation. The stream is emitted in this order:

1. exactly one header line (a record with `schema_version`),
2. `file` records, then `symbol` records (emitted per file as parsing
   progresses, before any relation is resolved),
3. `relation` records and the `external` endpoint records they reference,
4. exactly one trailing `summary` record (`record_type: "summary"`).

**The first header is intentionally lean.** It carries identity (`provider`,
`provider_version`, `repo_root`, `repo_key`, `commit`, `tree`),
`schema_version`, `capabilities`, `schema_features`, `language_versions`, and
the **profile metadata** — `profile`, `profile_limits`, `relation_set`, and
`skipped_relation_families`. Its `languages`, `language_tiers`, `warnings`,
`partial_failures`, `stats`, and `completeness` are empty/zero — those totals
are not known until the whole repository has been processed, and the header
is emitted before that so consumers can begin work immediately. The header
says so itself with `"totals_in_summary": true`; a header that a command
merges with its summary, such as the one in a golden or cached snapshot, has
the real totals and omits the field. No `schema_features` entry announces
it: the field marks one record rather than a capability, and its absence
changes nothing a reader must do, because every 1.x stream ends with the
authoritative summary whether or not the header says so. The profile
metadata is **header-only**: it is known up front and is therefore not
repeated in the summary.

**`checkouts` describes included and skipped checkouts.** When
present, this header-only array is sorted by parent-relative `path` and
advertised in `schema_features`. Each entry has a `kind` of `submodule` or
`nested_repository`. Included entries carry the exact `commit` read.
A `skipped` string explains an omission, such as `disabled`. A requested
submodule whose pin is unavailable still names that pin. A worktree
snapshot reports disabled gitlinks from stage zero of the Git index.
Selected submodules always use the pins in the parent's committed tree.
When you name clones in a plain workspace, the walk reports each unselected
clone it skips as a `nested_repository` with `"skipped": "disabled"` and
no `commit`.

The top-level `commit` and `tree` identify the parent. Include `checkouts`
when comparing inputs. Child paths and IDs use the parent root and namespace.
See [Include local checkouts](commands.md#include-local-checkouts).

**`repo_key` is the symbol-ID namespace, not a repository identity.** Remote
URLs are checked in the provider's established compatibility order: the last
configured `remote.origin.url` is checked first, then every non-origin remote
URL in Git config order. The first URL in that order matching a supported
github.com form yields `gh/<owner>/<name>`. A repository with no such URL — no
remote, gitlab, bitbucket, self-hosted — instead yields `local/<basename>`,
which is **not** globally unique. Two unrelated repositories whose directories
are both named `tools` publish the same `local/tools` in their headers and in
every symbol ID. A consumer must therefore use `repo_key` as a necessary and
not a sufficient identity test: a mismatch proves a foreign snapshot, a match
does not prove a native one. Pair it with `commit` and `tree` — or with the
consumer's own storage key — for identity. `graph doctor --json` advertises the
same `repo_key`, and the checkout's `repo_root`, before a snapshot is built, so
the key can be checked up front.

**`repo_root` in a stream header is `"."`.** Every path in the `snapshot`,
`symbols` and `edges` streams (native and compact) is relative to the repository
root, and the header names no checkout, so a stream written to a file or shared
does not disclose where the repository was checked out. A consumer that needs
the checkout resolves it itself, for example with `graph doctor --json` run in
the same directory. The field keeps its name and type; only absolute values are
gone, and the header's `schema_features` lists `portable_repo_root` so a
consumer can tell a portable header from an older one that named the checkout. The SCIP projection's `project_root` remains the checkout URI that format
requires.

**Symbol ID fields are not escaped, so an ID must never be split positionally.**
An ID is `<repo_key>:<language>:<file_path>:<kind>:<qualified_name>` joined with
`:`, and nothing escapes the fields. Two of them can carry a `:` of their own: a
`local/<basename>` key inherits whatever the directory is called, and a file path
may contain one on any POSIX filesystem. `local/weird:name:Python:od:d/mod.py:class:Cache`
is a well-formed ID that splits into seven fields, not five. The trailing fields
already do this routinely — `external:import:std::collections::HashMap`. A
consumer that reads `split(id, ":")[2]` as the path therefore mis-attributes
every record in such a repository, silently and without an error.

The four safe reads, all of which entire-graph uses internally and pins in its
own tests: compare a whole ID; anchor on the LAST separator for a trailing
segment; cut at the FIRST separator only inside the `external:<kind>:<value>`
namespace, whose kind cannot contain a `:`; and take a file path from the
record's own `file_path` field rather than from the ID.

**Symbol IDs are stable across content edits, and NOT across releases.** This
is two separate guarantees and consumers routinely conflate them.

*Within a release*, an ID is stable across ordinary content edits: it encodes no
line numbers, so editing a body, moving a symbol down a file, or editing an
unrelated symbol does not move it. This is the property derived data can be keyed
on, and it is pinned by tests.

*Between releases*, IDs are NOT guaranteed stable. A parser-identity correction —
fixing a symbol that was mis-qualified, mis-classified, or should never have been
emitted — re-keys the affected symbols by construction, and entire-graph ships
such corrections in ordinary minor releases. Through `0.x`, expect at least one
identity revision per minor release, affecting any language.

The signal is the `identity_revision` header field, described in
[ADR 0001](adr/0001-ga-schema-contract.md). **A consumer that persists symbol IDs
must store `identity_revision` alongside them and re-index when it changes**;
comparing the complete opaque string for equality is the whole protocol. A
consumer that ignores it will silently serve IDs that no longer resolve, and
entire-graph's own on-disk caches are keyed by the revisions it is derived
from for exactly this reason (per language and core; see
[ADR 0001](adr/0001-ga-schema-contract.md#parser-identity-corrections-and-consumer-upgrades)).

Note that a correction moves IDs in both directions. Removing a phantom symbol
can move a *real* symbol back to a shorter ID, because the phantom was forcing a
`#sig:` disambiguation suffix onto it. An ID gaining or losing a `#sig:` suffix
is therefore expected across an identity revision, not a sign of corruption.

**The final `summary` record is authoritative for aggregate metadata.** It
carries the real `languages`, `language_tiers` (each present language
classified `semantic` or `inventory-only`), `warnings`, `partial_failures`,
`stats` (including the `relations` count and `completeness_level`), and the
`completeness` breakdown. `stats.completeness_level` follows
`completeness.health.status`, so `ok` with a non-empty `partial_failures` is a
stated combination: file-scoped failures in fewer than
`threshold_percentage` (5%) of the eligible source files. Read
`partial_failures` for the files themselves; the level only says whether
their share crosses the threshold. It does **not** carry profile metadata; consumers
should read that from the lean header and must not expect it in the summary
unless a future schema version adds it.

**Merging the two.** A consumer that wants one fully populated header should
take the lean header and overlay the summary's aggregate fields (`languages`,
`language_tiers`, `warnings`, `partial_failures`, `stats`, `completeness`) on
top of it — summary wins for any field both records carry, the header wins
for the profile metadata the summary omits. For any aggregate total,
including per-language tier, read the summary, never the lean header.

**Ordering.** For a fixed input and profile the stream is deterministic and
stable (file, symbol, and relation order are reproducible across runs), but
it is not globally sorted. Consumers should key on record `id`/identity, not
on stream position.

**Unknown record types.** Consumers must ignore record types they do not
recognize within a supported major schema version, and must not assume every
line is a known type. A consumer that reads only the header and relations
should skip `file`, `symbol`, `external`, and `summary` lines rather than
erroring on them.

## Compact snapshot NDJSON v1

`snapshot --format ndjson` remains the default interoperable object stream.
`snapshot --format compact-ndjson` is a public, full-snapshot-only artifact
with a separate cache mode, `snapshot:compact-ndjson-v1`; it is rejected for
`symbols`, `edges`, and targeted `--to`/`--from`/`--relation` output. Its
first line is `["h", 1, header]`, and the version appears nowhere else.
Deterministic first-seen dictionary lines `d` precede positional `f` (file),
`x` (external), `s` (symbol), and `r` (relation) rows; a trailing `m` summary
is mandatory. A v1 symbol row has 14 fields including the tag. Schema 1.7
adds an optional fifteenth field, the boolean `true`, after the aliases for
a recovered symbol. Other symbols keep the original 14 fields.
A v1 relation row has the original 11 fields, plus an optional
twelfth `evidence_dropped` integer when the value is nonzero. For artifacts that
declare the current or an older supported schema minor, consumers accept the two
documented arities for each of these rows and reject other lengths.
For a newer minor in the supported major, consumers warn, decode each known
data row's required positional prefix,
ignore trailing additive fields, and skip unknown public data tags. The outer
`h`, `d`, and `m` arities remain exact because they are compact-envelope control
structure governed by the compact format version, not the record schema.
Consumers must also reject unknown format or schema-major versions, malformed
known field values, missing required fields, non-first or duplicate headers,
and missing summaries.

Save the artifact with `snapshot --format compact-ndjson --output <path>`.
A shell redirect works wherever the shell writes the bytes through unchanged,
but it is the shell that decides the encoding: in Windows PowerShell 5.1 `>`
is `Out-File`, whose default is UTF-16LE, and the result is not a compact
snapshot at all. The loader forgives one leading UTF-8 byte-order mark, which
is what that shell's `-Encoding utf8` adds, and refuses a UTF-16 or UTF-32
artifact by naming its encoding -- there is nothing to decode partway through,
since every byte of such a file is in that encoding.

All `h`, `d`, data, and `m` bytes count as raw compact artifact bytes;
dictionary overhead must never be subtracted. Compact output is loaded only
through the production compact loader and queried with
`snapshot-query --input <file> --symbol <id-or-name> [--from <stable-id>
--relation <TYPE>[,<TYPE>...]] --format ndjson`, which writes deterministically ordered
native symbol/relation records. For an artifact produced by the same build, its
decoded public projection and canonical semantic SHA-256 (normalized native
records in record order) must equal the normal NDJSON snapshot; the lossless
preflight enforces both. A newer-minor reader instead hashes its known
projection and carries `W_NEWER_SCHEMA_MINOR`, because intentionally skipped
additive facts cannot equal the newer producer's full projection. Matching only
the hash is not sufficient evidence of losslessness.

## Experimental SCIP snapshot protobuf

`snapshot --format scip` is an experimental, complete-snapshot-only projection for SCIP consumers. It writes a single binary SCIP `Index` protobuf to stdout and a single JSON omission note to stderr. It is rejected for `symbols`, `edges`, targeted `--to`/`--from`/`--relation` output, and `--progress`, and it is not served from the NDJSON or compact snapshot caches. The SCIP package version is the project's own declared version, read from the root manifest (`package.json`, then `Cargo.toml`, then `pyproject.toml`'s `[project]` or `[tool.poetry]` table), falling back to `0` when none declares one -- which is the common case for Go, since `go.mod` carries a module path and not a version. A root Cargo package may declare its version literally or inherit it from `[workspace.package]` in that same root manifest. A virtual workspace with no root `[package]` remains `0`: choosing a repository-wide value from member defaults would mislabel mixed-version or non-inheriting members until SCIP package identity becomes member-aware. The version is deliberately **not** the commit: a commit there would give every symbol a new identity on every commit, so nothing downstream could match a symbol across commits, and cross-index linking (the reason SCIP has the field) could never work. Commit and worktree provenance are carried instead by the omission note's `commit` and `tree`, by `--worktree` in `ToolInfo.arguments`, and by `worktree_snapshot: true`. Note that SCIP `Metadata` has no revision field of its own -- it carries `ToolInfo`, `ProjectRoot` and an encoding -- so the note is where the revision lives, once per index rather than inside every symbol. The manifest is read from inside the snapshot build, through the same validated content reader every other manifest read uses, so it is bounded, refuses non-regular files, and is pinned to the revision the snapshot describes. A version bumped only in a dirty working tree therefore cannot reach an index that describes a commit, and the version cannot come from a different revision than the documents beside it. Consumers must therefore treat `(repo, commit)` as coming from the envelope, not from the symbol: two indexes of the same repository at different commits share symbol identities by design, and merging them into one flat store without keeping their commits distinct would conflate them. If the underlying snapshot is partial, the same stderr JSON object includes `partial_snapshot`, `completeness_level`, `warning_count`, and `partial_failure_count` instead of mixing human warning text into stderr. Unlike the NDJSON encoders, the SCIP encoder retains the complete graph until it can write the one protobuf message, because a SCIP `Index` is a single protobuf message and cannot be streamed. Its memory use therefore scales with snapshot size: measured before token positions on this repository (about 28 MB of native NDJSON, 9,770 definitions, 25,476 references) peak RSS was roughly 170 MB against roughly 115 MB for `ndjson` and roughly 119 MB for `compact-ndjson`, so about 1.5x the streaming formats. That multiplier is not a guarantee for a much larger repository, where the absolute figure is what matters; measure before exporting a monorepo.

The note also carries what SCIP itself cannot express. Its `language_tiers` repeats the header's
per-language `semantic` / `inventory-only` classification, because every discovered file becomes a
`Document`: an inventory-only file -- listed but never parsed for symbols or relations -- is
otherwise indistinguishable from a semantically extracted one, and a consumer scoping trust per
language cannot tell them apart from the protobuf alone. Its `partial_failures` carries the
summary's failure records rather than only their count, because a count says something was
skipped while only the records say which path and why.

The omission note's `version` is independent of the native snapshot
`schema_version`. Consumers should check the note version before interpreting
the counters.

| Note version | Export | What the two position counters measure |
|---|---|---|
| `entire-graph-scip-omissions/v1` | Go rollback, `fast` and `syntax-only` | `emitted_references` counts whole-line occurrences from native evidence. `missing_evidence_relations` counts relations with a target but no usable line evidence. |
| `entire-graph-scip-omissions/v2` | Full Rust with acknowledged reference positions | `emitted_references` counts distinct measured occurrences. `missing_evidence_relations` counts relations with a target but no measured token, even when native evidence gives a line span. |

Both versions evolve **additively only** within a version, on the
tolerant-reader terms of [ADR 0001](adr/0001-ga-schema-contract.md).
Consumers must ignore unknown fields and accept missing optional fields.
An absent optional counter or flag means zero or false. Removing or renaming
a field or changing what an existing counter measures requires a new version.

The stderr note also reports what the encoder could not carry. `unidentified_records` counts records it could not key at all (a file with no path, a symbol or external endpoint with no id), and `unlocated_symbols` counts symbols with no file path, which are emitted but land in a synthetic document with no navigable definition location. `missing_source_relations` reports implementation metadata or containment that could not be attached because its source symbol was absent; missing targets remain in `missing_target_relations`. These are provider bugs rather than expected input, but this format reports them rather than letting an incomplete index look complete.

The protobuf contains `Metadata`, one `Document` per source path,
`SymbolInformation` for native definitions, definition occurrences and a
subset of reference occurrences. Well-formed native `DEFINES` and `CONTAINS`
relations are represented by symbol metadata and definition occurrences.
The note reports extension members whose `CONTAINS` relations disagree with
`ContainerID`, and structural relations that disagree with the defining file
or reference a missing endpoint.

The inheritance family (`IMPLEMENTS`, `INHERITS`, `EXTENDS`, `OVERRIDES`)
becomes `SymbolInformation.relationships` with `is_implementation`, which
SCIP uses for “Find Implementations”. The note counts these links in
`emitted_implementations`. Only member-to-member relationships also get
`is_reference`, so SCIP can merge the two members' references.

A definition occurrence marks the declaration's first line, including the
first annotation, decorator or `template<...>` line when present. Its
`enclosing_range` covers the full declaration and body. This keeps a
definition from overlapping every reference inside its body. Whole-line
ranges stop at the end of the indexed source. An unterminated final line
ends at its UTF-8 byte length, and an empty document has only the position
`0:0`.

SCIP names such as `local 0` are scoped to a single document. A native
relation can heuristically resolve to a nested callable defined in another
file. Both note versions count that inaccessible target in
`missing_target_relations` and omit its references and implementation link.
The v2 note also includes rejected measured occurrences in
`reference_sites.omitted_sites`. Legacy evidence outside the target's
document cannot provide a local reference. An inaccessible local parent
is omitted from `enclosing_symbol` and counts as a missing source for its
`CONTAINS` relation.

### Source encoding

`Metadata.text_document_encoding` describes the files on disk for the
entire index. The snapshot command reports `UTF8` when it verifies all
documents as UTF-8, including UTF-8 with a byte-order mark. It leaves
this field unspecified for mixed encodings, other encodings, or a
document whose bytes could not be checked, such as an oversized file.
The index does not embed source text.

`Document.position_encoding` always counts UTF-8 bytes in the decoded
source. A renderer reading raw Windows-1252, UTF-16 or UTF-32 bytes can
therefore misplace ranges even when its strict check succeeds. To verify
those ranges, prepare a UTF-8 mirror of the indexed revision using
[`sem.DecodeSource`](../internal/sem/source_encoding.go). Keep relative
paths and line endings unchanged. Point the renderer at the mirror.

```sh
scip snapshot --strict --from index.scip --project-root "$UTF8_MIRROR" --to "$SNAPSHOT_DIR"
```

### Reference positions

The default Rust engine collects identifier positions only for
`snapshot --format scip --profile full` (the default snapshot profile).
The companion must acknowledge position support or the export fails.
Ordinary snapshots, agent commands, cache keys and native relation evidence
are unchanged. The `fast` and `syntax-only` profiles do not request positions.
Explicit rollback with `ENTIRE_GRAPH_ENGINE=go` retains the previous SCIP
projection of native evidence as whole lines. Coincident whole-line
references with the same symbol and roles count once in `emitted_references`.

Full Rust exports emit a reference for each measured identifier the graph
resolves. Lines and UTF-8 byte columns are zero-based and the end
is exclusive. Two calls to the same target can share one native relation and
still produce two occurrences on the same line. Coincident occurrences with
the same document, range, target and roles collapse into one, including a Go
`go f()` represented by both `CALLS` and `ASYNC_CALLS`. Target resolution
remains heuristic. The position locates the spelling in the source and
does not increase confidence in the chosen target.

Direct calls are covered in Go, Rust, Java, C#, Kotlin, Scala, Groovy, Swift,
Zig, Lua, R, Perl, Ruby, Elixir, Objective-C, Objective-C++, JavaScript,
TypeScript, Vue, Svelte, Astro, C, C++, Python, F#, Dart, SQL, Bash, Zsh, Clojure,
ClojureScript and PHP. Coverage varies by syntax and resolver. Additional
measured forms include the following.

- Objective-C++ member calls and messages use the member name or the first
  selector component at its original position in the `.mm` file.
- Go receiver and interface calls, including qualified calls to local and
  external packages. An interface call can refer to more than one target at
  the same location. In `log.Print()` with `log` bound to `fmt`, the range
  covers `Print` and the external symbol is `fmt.Print`. Go function and
  method values can also carry positions outside a call.
- JavaScript and TypeScript callbacks, namespace calls and awaited calls,
  Python attributes, and constructor calls in Python and TypeScript.
  Imported aliases use the spelling at the call site.
- Julia and Erlang calls and Haskell and OCaml function applications.
  Passing a function to `map` does not by itself count as an application.
- JSX opening tags, Vue listeners and Vue, Svelte and Astro template
  identifiers. A script call and two tags on the same relation produce
  three distinct occurrences.
- Go and C field accesses, including separate read and write roles.
- Explicit hierarchy references and simple parameter and return types in
  Go, TypeScript, Java, C#, Python, PHP and Rust, plus JavaScript base
  classes. A single embedded type in Go can contribute to both `EXTENDS`
  and `INHERITS` and still produce only one occurrence.

A relation without a measured token yields no reference occurrence, even
if the evidence occupies just one line. Measuring a call through an import
does not imply that the import declaration has a measured position.
Definitions and implementation relationships remain available.

The v2 note counts `missing_evidence_relations` once per
reference-like relation with a target and no usable site. These families
are `IMPORTS`, `CALLS`, `CONSTRUCTS`, `ASYNC_CALLS`, `EXTENDS`, `INHERITS`,
`IMPLEMENTS`, `OVERRIDES`, `USES_TYPE`, `PARAM_TYPE`, `RETURNS_TYPE`,
`READS_FIELD`, `WRITES_FIELD`, `ACCESSES` and `X-ENTIRE:REFERENCES`.
A relation count cannot tell how many source tokens were missed. The note
counts unsupported families separately in `unsupported_relation_counts`.

The v2 note includes `reference_sites`. Its `by_language` groups those
relations by source language and family, with counts for relations,
missing targets, missing evidence and emitted references. The site counters
have different units.

- `duplicate_sites` counts repeated ranges merged for the same relation
  and coincident occurrences suppressed across relations.
- `omitted_sites` counts candidates rejected during binding or source mapping
  and measured sites without a target or a surviving native relation.
  It cannot count unrecognized call forms.
- `truncated_sites` counts overflow in the Rust collector and when the
  host merges multiple batches. The first 4,096 distinct ranges in source
  order are retained per source, target and relation type.

```json
{
  "record_type": "scip_omissions",
  "version": "entire-graph-scip-omissions/v2",
  "format": "scip",
  "unsupported_relation_counts": {"DATA_FLOWS": 1},
  "missing_target_relations": 0,
  "missing_evidence_relations": 0,
  "emitted_definitions": 2,
  "emitted_references": 2,
  "reference_sites": {
    "duplicate_sites": 0, "omitted_sites": 0, "truncated_sites": 0,
    "by_language": {"Go": {"CALLS": {"relations": 1, "emitted_references": 2}}}
  }
}
```

The native NDJSON stream remains the lossless provider contract. The SCIP export is an interoperability artifact for navigation tools whose model is definitions and references, so consumers that need full Entire Graph relation semantics must keep using `--format ndjson` or `--format compact-ndjson`.

## Progress telemetry

The optional provider progress callback (`--progress` on the stream commands)
exposes process-local performance telemetry only. Its typed phases are
`inventory` (source preparation/file discovery), `parse` (header output,
registration aliases, file/symbol output, and index construction),
`relations` (relation resolution), and `finalize` (external output plus
trailing-summary construction and serialization). Each event carries elapsed
time since that phase began and total provider-work time since snapshot
entry. Progress lines go to stderr; stdout remains valid NDJSON. Telemetry
fields are not snapshot schema fields and never alter emitted semantic
records.
