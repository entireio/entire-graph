# ADR 0001 — GA semantic-provider schema contract

Status: Accepted
Date: 2026-07-03

## Context

`entire-graph` emits a semantic index consumed by downstream tools (notably
`entire-brain`). The wire format carries `schema_version` in `major.minor` form.
The provider currently advertises **`1.7`** (`internal/sem/provider.go`
`SchemaVersion`), where the `1.1` minor adds *optional, additive* relation fields
that tolerant readers ignore. A compatibility policy already exists in the
[semantic provider requirements](../semantic-provider-requirements.md), but it
was never ratified as the frozen contract for General Availability, and the
requirements document's example header still showed the older `1.0`.

For GA we need a single, stable, machine-checkable contract so consumers can pin
against it and so future changes have clear, non-breaking rules.

## Decision

**GA ships on schema `1.x`, with `1.7` as the current minor. `1.x` is the frozen,
stable GA contract.** We do NOT roll back to `1.0`; `1.1` is strictly additive
over `1.0` and every `1.0` reader already tolerates it.

The contract, stable for the entire `1.x` major:

1. **Major = compatibility boundary.** Consumers refuse an unknown *major*
   version. Everything within `1.x` is guaranteed mutually intelligible.
2. **Minors are additive only.** A new minor may add optional fields or optional
   record kinds; it may never remove a field, change a field's meaning, or make a
   previously-optional field required.
3. **Tolerant readers required.** Consumers ignore unknown fields within a
   supported major, and warn (not fail) when they see a newer supported-major
   minor, since additive facts may have been skipped.
4. **Extensions are namespaced.** Unknown/experimental relation types use an
   `X-provider:RELATION` namespace so they never collide with core types.
5. **Breaking changes require a major bump** (`2.0`) and a migration note; they are
   out of scope for the `1.x` GA line.

`entire-brain` ingestion MUST follow the tolerant-reader rules above: accept any
`1.x`, ignore unknown fields, warn on a newer minor.

## Amendment (2026-08-29) — `schema_version` answers two questions, not one

The rules above govern **interchange**: bytes one build produces and a
*different* build reads. Three separate changes then applied `SchemaVersion` to
three different jobs, and two of them read the same field by different rules,
which looked like a contradiction until it was written down. It is not one.

**Interchange compatibility is per-major.** A consumer reading a snapshot
another build wrote accepts any `1.x`, ignores unknown fields, and warns on a
newer minor (clauses 1-3 above; implemented by `CheckReadableSchemaVersion`).
There is a compatibility promise here, so there has to be a tolerance band.

**Cache identity is exact.** An on-disk cache entry is bytes *this* build wrote
for its own later reuse. There is no second party, no compatibility promise to
keep, and no migration path — and the always-correct answer to "was this written
under a different schema" is simply to rebuild, which costs one index and is
never wrong. So cache-entry validity requires `SchemaVersion` to match
**exactly**, and an absent or unparseable version fails closed into a rebuild.

These are not in tension: a tolerance band exists to avoid discarding data you
cannot regenerate, and a cache is by definition data you can regenerate. Reading
the per-major rule as governing cache validity would serve entries written by a
build whose record shape has since changed; reading the exact rule as governing
interchange would refuse snapshots the contract above promises to accept.

**The persisted `Result` payload is interchange**, so its shape is governed by
the major and may only grow within it. That shape is frozen and its digest is
pinned beside the exact version string, so the shape cannot move without the
version question being asked in the same edit. The reflection guard covers every
reachable user-defined named type: struct fields include anonymous-promotion and
`encoding/json`-valid explicit-name taggedness in an unambiguous quoted record,
while named scalars, slices, maps, arrays, and pointers record a canonical
underlying-type descriptor. Type references recurse through composite wrappers
and qualify named types by full import path. Reachable interfaces, named or
unnamed, are rejected because their runtime concrete values cannot be statically
frozen. The guard also rejects custom `json.Marshaler` and
`encoding.TextMarshaler`
implementations, including pointer receivers; either can replace ordinary value
bytes, and text marshaling also controls supported map keys. Finally, an exact
`omitzero` field may not use a value- or pointer-receiver `IsZero() bool` hook,
because that can change field omission without changing its reflected shape.
Any of these customizations requires an explicit serialized contract plus the
same schema-version decision.

| question | rule | enforced by |
|---|---|---|
| may I *read* bytes another build wrote? | same major; warn on newer minor | `CheckReadableSchemaVersion` |
| may I *reuse* a cache entry I wrote? | exact match; absent fails closed | cache-entry validity checks |
| may this payload's shape change? | additive within a major; break needs `2.0` | frozen closed reachable shapes + pinned digest; interfaces and JSON/text/`IsZero` hooks rejected |

## Consequences

- Consumers may pin `>=1.0 <2.0` and rely on additive-only evolution.
- The `1.1` additive relation fields are part of GA; they are not gated or
  experimental.
- A follow-up adds a brain-side ingestion contract test that asserts
  `entire-brain` parses current `entire-graph` `1.x` output (tracked separately).
- The stale `1.0` example header in the
  [semantic provider requirements](../semantic-provider-requirements.md) is
  updated to `1.1` for consistency with the emitted version.

### Parser identity corrections and consumer upgrades

`identity_revision` is an additive, opaque field on the snapshot header and on
`graph version --json`, and the persisted diff/checkpoint Result payload.
Schema `1.2` adds this optional field to the `1.1` contract; its presence does
not change the stable-ID format or require a major bump. It identifies parser
rules that affect existing symbol
IDs or entity-history keys; it does not replace `schema_version` or
`stable_id_version`. Its absence means legacy parser rules. Consumers comparing
stored and current revisions must treat inequality (including missing/present)
as a need to refresh derived semantic data. History consumers must also migrate
previously persisted entity deltas rather than merely append newly parsed ones.

It is one opaque string per build. Read the installed provider's value with
`entire graph version --json`; the stream header and the diff envelope carry
the same string. Compare the complete opaque string for equality. Revisions
can include non-numeric values such as `js-ts-callable-scope-1` and have no
defined ordering. It does not change the individual symbol-ID format.

Since trail 3653 the string is derived from one revision per language and one
core revision (`internal/identity/revisions`), and it changes whenever any of
them changes. Its form is `<core>-<16 hex digits>`, at most 128 characters
with no control characters, but consumers must not parse it. The additive
`identity_revisions` object of `entire graph capabilities --json` lists the
core revision and each language's own; a language not listed is covered by
the core revision. Graph's own caches are keyed by the revisions of the
languages a tree holds plus the core revision, so a bump of one language
invalidates only the cached extractions of that language and the snapshots of
trees that hold it, while the reported `identity_revision` changes for every
repository. A release keys these caches on the engine's name (the Rust engine
or the frozen Go engine) rather than on the bytes of its companion binary, so
this holds from one release to the next: a released engine's output for a
language changes only together with that language's revision or the core
revision. Upgrading keeps the cached extractions of every language whose
revision did not move; the whole-repository snapshots also record the provider
version, so they are rebuilt from those extractions once after an upgrade. A
development build (unstamped, a CI build of a branch, or a version `git
describe` gives away from a tag) and any companion named by
`ENTIRE_GRAPH_RUST_BINARY` also key on the companion's bytes, so they never
share an entry with a release or with another such build. Before trail 3653
there was one global revision, last `"60"`.

#### Upgrading to per-language revisions (trail 3653)

The release carrying trail 3653 changes `identity_revision` once, from `"60"`
to a derived value such as `61-0346fdd26a05c434`. No symbol ID, name or kind
changes with it: the parser rules are those of revision `"60"`. A consumer
that keys stored data by the revision still sees a new value and refreshes.
An Entire Brain user runs, in each repository, `entire brain refresh`, then
`entire brain entities migrate` where entity history exists, as Brain's
`docs/graph-identity-upgrades.md` describes; `entire brain entities history`
keeps the original commits. Graph's own caches are rebuilt once on first use,
because the core revision and the cache layout move with this release; later
releases rebuild only what a moved revision covers.

Revision `"5"` cuts Julia signatures to declaration headers. Same-name Julia
overloads use a `#sig:<hash>` suffix derived from the signature, so their IDs
change even when the indexed source is unchanged. Unique-name Julia symbols keep
their IDs. Revision `"5"` also retains the body as rename evidence for Julia
definitions, both in single-line fingerprints and in fallback similarity;
unrelated replacements no longer match on parameter types alone.
Consumers upgrading from revision `"4"` or earlier must refresh derived snapshots
and recompute persisted entity deltas using the new parser, preserving source
commits, checkpoint/session provenance, and authored memory. The local provider
and search cache bumps alone do not migrate a downstream consumer's stored IDs
or history. Verify consumer support for revision-mismatch migration before
deploying this revision.

Revision `"4"` extends the nested-callable correction to Swift, Kotlin, Rust and
PHP. Those nested declarations receive corrected function IDs, and real members
whose names collided with phantom nested members can lose their `#sig:` suffixes.

Revision `"3"` adds the Python nested-callable correction
(issue #199). A callable declared inside a Python method body was qualified by
the enclosing CLASS, so `def helper(...)` inside `C.m` emitted the method
`C.helper` — a member no instance of `C` has ever had, because the name binds in
the method's local frame when the method runs and is gone when it returns. It is
now qualified by the enclosing CALLABLE: `C.m.helper`, kind `function`, marked
local. Two kinds of ID move as a result:

- Every Python nested-callable symbol is re-keyed from
  `…:method:<Class>.<name>` to `…:function:<Class>.<method>.<name>`.
- Real class members whose names collided with a nested callable are re-keyed in
  the opposite direction — *back* to their bare ID. Before this revision,
  `C.helper` (phantom) and a real `C.helper` shared one base ID, so the
  signature-disambiguation branch fired for both and pushed the real member onto
  `…:method:C.helper#sig:<hash>`. With the phantom gone the collision is gone and
  the real member returns to `…:method:C.helper`.

Revision `"2"` included trail 154's JS/TS callable-scope
corrections and trail 163's anonymous default-export corrections. Callable exports
previously classified as classes receive corrected function IDs, phantom exports
in comments and literals are removed, and corrected source ranges/signatures can
affect entity history. The original token `js-ts-callable-scope-1` and the interim
`js-ts-callable-scope-2` are historical values, not separate language revisions.

Consumers upgrading from either historical token must refresh derived snapshots
and recompute persisted entity deltas using the current parser, preserving source
commits, checkpoint/session provenance, and authored memory. A revision mismatch
is the migration trigger; changing the producer token alone does not implement
the consumer migration. Verify consumer support before deploying this revision.
Future changes that re-key existing symbols in any language must revise this token
and document the corresponding consumer migration; ordinary body edits do not.

### Compact snapshot reader compatibility

Trail 163 raises the compact summary allowance from 16 MiB to 128 MiB and enforces
the same ceiling on encoding and decoding. Older readers can still reject summary
records larger than 16 MiB; upgrade readers before exchanging these larger
artifacts. The identity revision describes parser identity rules, not compact
reader compatibility, and does not remove this reader upgrade requirement.

### Source-file health accounting (schema 1.3)

Schema 1.3 adds optional `completeness.health` counts, percentages, threshold,
status and language totals, plus an optional partial-failure `language` for
source classification when no file record is available. The existing completeness status still describes
indexing usability; its heuristic now uses unique eligible source files and an
inclusive 5% degradation threshold, retaining stronger safeguards. Diagnostic
arrays remain intact. Both cache families are versioned to discard obsolete
calculations. The persisted Result shape and symbol identity revision are
unchanged. See [operations](../operations.md#graph-health) for denominator policy.

### Derived relation provenance (schema 1.4)

Schema 1.4 adds the optional native relation `provenance` field, detected through
`schema_features: relation_provenance`; no existing field is removed, retyped,
or reinterpreted. The three labels and their conservative derivation are defined
in [snapshot format](../snapshot-format.md#relation-provenance-schema-14).
Older supported-major readers ignore the additive field and may warn on the
newer minor. No consumer identity migration or parser revision change is needed.

`RelationRecord` uses an explicit JSON hook to compute the field from final
relation inputs. This hook is covered by a serialized field contract, refinement
and tolerant-reader tests, compact projection/hash parity, SCIP projection tests,
and cold/warm CLI cache output tests. It is outside the persisted `Result` type
graph: its reflection-based no-hook guard and pinned wire-shape digest remain
unchanged. The Result version is re-pinned to 1.4 with its existing shape digest.
Both cache families already include the exact schema version in their addresses
and reject a mismatched envelope, so this bump invalidates pre-provenance data
without changing parser identity or the compact v1 row layout.

### Dependents evidence (schema 1.5)

Schema 1.5 adds the optional `dependents_evidence` field to `EntityChange` in
the persisted `Result` (`diff`, `analyze`, `commit`, `checkpoint`). It states
whether a `dependents_count` value is a heuristic estimate or one degraded
further by a scan limit. No existing field is removed, retyped, or
reinterpreted, and `dependents_count` keeps its meaning. The Result was
re-pinned to 1.5 with a new shape digest.

### Diagnostic effect scope (schema 1.6)

Schema 1.6 adds the optional `effect_scope` field (`file` or `snapshot`) to
`ProviderWarning` and `PartialFailure`, advertised as
`schema_features: partial_failure_effect_scope` and in capabilities. No existing
field is removed, retyped, or reinterpreted; `effect_on_semantic_completeness`
keeps its prose. Older supported-major readers ignore the field and may warn on
the newer minor.

`ProviderWarning` is reachable from the persisted `Result`, so its frozen shape
gains the field and the Result is re-pinned to 1.6 with a new shape digest. The
field is a plain tagged string, not a JSON hook: it is stamped from
`DiagnosticEffectScope(code, file_path)` where diagnostics leave the provider
(snapshot summary, derived selective view, search response, diff result), and
every code in the source must be classified. Both cache families address the
exact schema version, so this bump also retires entries written without the
field. Parser identity revision and stable symbol IDs are unchanged.

### Diff change types: `decoration_changed` (no version bump)

`EntityChange.type` gains the value `decoration_changed`: a declaration whose
signature and body are unchanged but whose attributes, decorators, annotations
or doc comments changed. No field is added, removed or retyped, so the
persisted `Result` keeps its shape digest and `SchemaVersion` stays at 1.6.
`body_changed` and `signature_changed` keep their meaning; what changed is the
evidence behind them, which now ignores comments and the whitespace between
tokens and leaves nested declarations out of their container. Readers that
switch on known change types MUST treat an unknown value as a change of
unknown severity rather than drop it, as `risk` does (it ranks an unrecognised
type with additions). A changed file that carries a generated-code marker is
reported through the existing `ProviderWarning` shape as the file-scoped info
code `W_GENERATED_FILE`, not through a new `FileChange` field.

## File sources for test relations

The additive `schema_features` entry `tests_file_source` indicates that a
`TESTS` relation may have a file ID in `from_id`. Resolve that ID against
both file and symbol records. Jest and Vitest callbacks use the spec file
as their source and retain the call location in evidence. Named test
functions can still use a symbol ID. The feature describes support for
these endpoints even when a particular snapshot has no test relations.

## Recovered symbols (schema 1.7)

The `symbol_recovery` feature adds the optional `recovered` flag to symbol
records. Compact v1 appends a fifteenth field only for recovered symbols.
The newer minor tells 1.6 readers to warn and skip the extra field. The
persisted diff `Result` has the same shape and digest under 1.7.
