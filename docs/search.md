# Search results and ranking

`entire graph query` turns a plain-language task description into ranked
source regions. This page describes what comes back and how to read it,
verified against current output. `entire graph query --help` documents the
flags. Supply the query with `--query`, or as one quoted argument after all flags:

```sh
entire graph query --repo . --format text "where is token refresh handled?"
```

Use one form at a time. Queries beginning with `-` require `--query`.

To search one package, pass `--in <dir>` relative to `--repo`. For example,
`entire graph query --repo . --in internal/cli --top-k 3 "parse arguments"`
uses up to three slots for that directory and its descendants. The scope
applies before `--max-indexed-files` and also covers `--deep`, graph expansion
and related results. A scoped query runs a fresh search even if a session
has a saved answer. Repository diagnostics and build manifests used to
derive a verification command can still describe the wider checkout.
See [interactive lookups](commands.md#inspect) for path rules
and exit codes.

## Ranking

Ranking is hybrid: lexical scoring over bodies, identifiers (camelCase and
snake_case aware), signatures, and paths, expanded through the code graph to
callers, callees, usage sites, and same-container neighbors of strong lexical
candidates. Each result carries a `signals` array naming why it ranked (for
example `path`, `body`, `symbol-name`, `graph:callers`, `complete-symbol`), so
a surprising hit can be audited instead of trusted.

For a descriptive query, each parsed function or method is one lexical
document. Words can match in its name, attached comment and body even
when only a short region fits in the result. Search counts occurrences
throughout the function. For length normalization it uses the tightest
passage containing the distinct words that matched, measured in tokens
with nearby context. A distant repeat therefore need not enlarge the
passage. The displayed window favors distinct query words close together.
Its size does not change the document's term counts or length.

Search follows Rust function documentation across outer attributes and
their trailing comments. Unicode escapes, quotes, closing brackets and
blank lines inside ordinary or raw strings leave the attribute intact.
A blank line before the declaration breaks the connection. Search
excludes module documentation from the function.

A match in a name earns the same credit as a match in the signature,
plus a bonus proportional to the share of distinct query words the name
covers. A word found in fewer documents carries more weight, but one
word never counts for as much as two. Repeated and absent words do not
dilute that share. When deciding whether a query is about a declaration,
search also considers the indexed parts of compound identifiers.

In a description, a word earns one match across a symbol's name and
signature. A name match takes priority. A stem or abbreviation can stand
in for one missing word. For example, when a query asks for both
`authentication` and `authorization`, a parameter named `auth` supplies
one match. A separate `authorization` parameter lets `auth` count for
`authentication`, so both words contribute. A stem inside an already
matched word earns no extra credit. If the query explicitly includes
both spellings, each can contribute.

When a query word matches the whole symbol name, the other words in the
same result help distinguish it from a match inside a longer name. Each
word outside the qualified name contributes once, with partial credit
for an inflection. A whole name alone gets no extra support.

A direct lookup by name or qualified name keeps the usual scoring windows
for all candidates. A function that only mentions the name contributes to
the average document length used to rank identically named declarations.

When the indexed graph resolves a covering test to a function, matching
words in the test's name contribute to the function's score. The
`test-name` signal identifies this evidence. A word counts once per
function even when several tests or edges supply it. An inline test can
qualify through its resolved `TESTS` edge. A test-scope file marker,
a helper in a test file or a name-only guess does not establish coverage.
An explicit test-support marker takes precedence over a test-like name,
even when the graph resolves the helper's call.
A selective index can omit the target, in which case there is no credit
to transfer.

Comment and body words use the same singular and plural forms as names.
For example, `story` matches `stories` in either direction. An alternate
spelling earns partial credit once if the requested spelling is missing.
If both occur, only the requested spelling counts toward frequency.
A longer word like `storyboard` neither earns credit for `story` nor
reduces the name bonus for other words in a descriptive query. The
extra text windows searched by `--deep` use the same rules for scoring
and choosing the focus line. Paths keep their existing matching rules.
Prose documents keep their own word-family and heading scores in both
search modes.

Generated files carry the `generated-prior` signal and are placed in the
`docs-and-fixtures` section rather than the primary ranking, unless the query
asks for generated code (for example `generated`, `codegen` or `bundle`).
They are recognised by path: `generated/`, `gen/`, `dist/` and `build/` trees,
amalgamations, lock files and minified files, and generator output names such
as `*.g.dart`, `*.freezed.dart`, `*.pb.go`, `*_pb2.py`, `*.Designer.cs`,
`*.g.cs`, `bundle.js`, `*.bundle.js` and `*.chunk.js`. They are also recognised by
content: a generator's notice in the comments that open the file, such as Go's
`// Code generated ... DO NOT EDIT.` (written by protoc-gen-go, stringer,
mockgen and sqlc in any comment syntax), `@generated`, C#'s `<auto-generated>`,
or a "generated by ..." line paired with "do not edit" (protoc, Thrift,
FlatBuffers, Swagger and OpenAPI generators, Dart's build_runner). Text after
the first line of code, including strings, is not read. Each notice must open
its comment line (Go's notice must be the whole line), so prose that only
mentions generated code, `@generated` or `<auto-generated>` does not mark a
file.

Results are byte-budgeted to drop into an agent's context: top hits carry full
snippets, later hits shrink to locators, and `--max-context-bytes` bounds the
total (`0` removes the bound). `--top-k` caps normal results, including automatic
related sites and covering tests. Explicit `--callee-hop` is an exception: it may
add called-helper results beyond that cap, under its existing byte-budget and
ranked-source protections.

### Experimental graph ranking

`--ranking current` is the default. To rerank the same semantic candidates
before selection, use `--ranking graph`. For example,

```sh
entire graph query --repo . --ranking graph --format json "token refresh failures"
```

The experiment seeds personalized PageRank with positive candidate scores
and returns dangling mass to those seeds. Calls carry their resolution
confidence as weight. Type references carry half that weight, and reverse
links carry half the forward weight. Only the strongest link per ordered
pair counts. The blend gives the existing score 80% and PageRank 20% after
normalizing each to its maximum. With `--deep`, sparse fusion follows this
step. Graph mode runs a fresh query even when a session payload is available.

When the semantic pool contains exact symbol or path matches, the current
ranking first selects results through diversity, sparse fusion and fix-site
promotion. Graph ranking then reorders only the selected non-exact semantic
hits. Exact hits and sparse results keep their slots. Each slot retains its
selection score. The diagnostic combined score shows the blend before pinning.
The entire current order is preserved when no candidate edges or positive seeds exist, or when work exceeds
2,000 candidates, 100,000 relations incident to candidates, 10,000 directed transitions or
80 iterations. JSON and NDJSON report the reason in `stats.ranking.fallback`.
Text and agent output report it on stderr. Only JSON includes per-result
`ranking.lexical`, `ranking.graph` and `ranking.combined` for reranked hits.

## What a response contains

The default format is JSON, one object per query:

- `results`: ranked hits. Each has `file_path`, `start_line`/`end_line`, a
  `focus_line`, the symbol's `kind`, `qualified_name`, and `signature` when the
  hit is a known symbol, the `signals` that ranked it, and a source `snippet`.
  Trailing entries in `section: "related"` are zero-scored context, such as
  callers, siblings, or a covering test adjacent to the real hits.
- `literal_cluster`: occurrences of a distinctive literal from the top hits,
  tagged by role (edit site vs consumer). With `--in`, `directory` names
  the scope of the hits and totals.
- `verify_command` suggests a check and names its evidence. The `tier` describes
  how the command was derived. Even the narrowest supported command can run a
  whole package. The optional `scope` distinguishes an anchored Go test (`test`),
  a Cargo substring (`filter`), an unfiltered Cargo target (`target`), a
  `package` or a `suite` fallback. An absent scope makes no claim about test count.
  Text and agent formats render the suggestion under `VERIFY:`. Inspect the
  command before running it (see [trust and security](trust-and-security.md)).
  Confirm the intended tests actually ran, including for filtered commands.
  When no in-scope command can be derived for a subdirectory `--repo`, manifest
  discovery may continue to the enclosing physical Git checkout root. The
  emitted command uses `cd <absolute-physical-root> && ...`, including that local
  path in its derivation evidence, so a symlinked scope cannot redirect a relative
  parent walk into another checkout. `--head` reads committed manifests;
  working-tree reads stay confined to that checkout and refuse symlinked files.
  A subdirectory with its own build root keeps its in-scope command.
  Language-specific suite fallbacks require a matching source or covering test;
  a neighboring manifest alone does not assign an unrelated language's runner.
  Native Go inputs require bounded, same-package evidence (and a real `import
  "C"` for cgo inputs). This does not evaluate platform/build constraints or
  infer SWIG-generated sources. The `targets` description distinguishes a whole
  suite from an identified narrow command.
- `stats`: counts, byte accounting, latency, and `index_cache_hit`.
  A `preselection_backend` or `identifier_usage_preselection_backend`
  of `index` identifies matches found through the committed text index.
  `index_text_reads` counts decoded members, including repeated accesses
  across phases. The source-read counters count blobs loaded by the
  search engine separately. A fallback `git-tree-grep` scan runs in Git
  and reports its scope through the backend, pass and file counts.
- `warnings`, `partial_failures`, `completeness`: machine-readable coverage:
  which languages and how many files/symbols/relations backed this answer, and
  what was skipped or failed.

## Formats

- `json` (CLI default): everything above, including the full diagnostics.
- `ndjson`: a record stream without component scores, with a trailing
  `search_summary`.
- `text`: human-readable tiers with full snippets for top hits, terse locators
  after, then the `VERIFY:` line. Does not report cache state.
- `agent` (installed guide): compact ranked output with a latency/cache header
  (`Index: cache-hit (…ms) | Query: …ms | …`), degrading gracefully under
  tight byte budgets.

## Complete bodies in agent output

An agent result header may carry `[complete]` when the producer certified the
whole primary symbol body and display preserves its source bytes. A clipped
unit, a head window, or a body rewritten by terminal escaping or quarantine is
not certified. File names and other metadata escape the reserved token so they
cannot impersonate this header annotation. JSON/NDJSON retain the original data.
Text output also omits the `complete-symbol` signal when display changes the body.

The agent renderer prefers the whole certified body with its marker. If it
cannot fit, it retains an unmarked source window or declaration when possible,
then falls back to a locator. Unmarked source makes no completeness claim.
Ordinary uncertified results retain excerpt fitting and trailing-line behavior. A genuine
final source blank line is preserved only on the certified path; an ordinary
line terminator does not become an extra source line.

Marker absence is conservative: it does not prove that a body is incomplete.
After allocation, selected primary results can also receive certification when
identity, symbol bounds and exact source bytes agree and the signal fits the
remaining serialized budget. Other already-visible callables may stay uncertified. `--full-unit-top` requests explicit unit expansion;
a safety-clipped forced unit still cannot claim completeness. Renderer tests
cover certification through both opportunistic enclosure and forced-unit paths
without adding signals after the producer's byte budget has been finalized.

## Profiles

Term-rarity weights use content frequencies across the search scope when
the search can establish exact counts. A bounded search or unread files
may require statistics from the inspected sample. This corrects a bias from
counting only files preselected for matching the query, and can change result
order. Other ranking inputs, such as average candidate length, can still vary
between backends. The [pinned scoring comparison](../bench/search/README.md)
records a limited before/after cohort and its coverage boundaries.

`query` defaults to `--profile fast` (shallow, high-precision call
resolution). The installed agent guide asks for `--profile full`, which
enables the complete relation set and deeper graph expansion. Profile is part
of the cache key, so mixing profiles across runs builds separate cache
entries. See the [operations cache guide](operations.md#cache).

The guide also asks for `--format agent`, which is a cost choice rather than a
depth one. Measured on one query against this repository, `--profile full` with
the default json rendering came to 17595 bytes and the same query with
`--format agent` to 6011 -- 2.93x cheaper for the same results. json carries a
fixed diagnostic floor (`repo_ignored`, `warnings`, `completeness`,
`partial_failures`, `stats`) that `--max-context-bytes` does not bound, and the
agent renderer is the only one whose ceiling binds the whole payload rather than
`results` alone. Profile is not where the cost is: `full` versus `fast` differed
by 42 bytes on the same query.

Session replay requires a clean VCS revision stamped into the producing binary.
Unstamped or modified builds always search again; a changed producer invalidates
the stored answer. This identifies a source revision, not the toolchain or build
flags. Binaries installed without VCS metadata trade replay reuse for freshness.

Declaration rendering preserves the parser’s name line when an uncertified source
window would otherwise omit it. Exact-identifier answers retain every matching
definition or fall back to the ordinary ranking. Certified source keeps its whole
body and completeness marker, including in exact-name answers; when that body
cannot fit, the ordinary renderer may retain an unmarked declaration or source
window before falling back to a locator. Additional passages
cannot spend the primary location’s reserved space. Declaration floors are used
only when they collectively fit, preserving the bounded rank-weighted allocator.
