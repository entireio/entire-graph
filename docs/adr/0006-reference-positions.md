# RFD 0006 — Measured reference positions for SCIP

Proposed for discussion · Opened 2026-08-27 · Revised 2026-12-24

## Recommendation

**Keep Option D confined to full Rust-backed SCIP exports.** Phase 1
measures direct calls across the shared scanner paths. [Phase 2](#phase-2--receivers-indirect-calls-and-specialist-scanners)
adds more reference families. The [agent experiment](../../bench/scip/agent_sites.md)
improved navigation on a labeled fixture but did not establish an
end-to-end latency or storage benefit. Keep current agent behavior.

A graph edge answers “which symbols call this function?” A SCIP occurrence
also answers “which identifier is under the cursor?” In the baseline export,
a call in a 100-line function could make every line look like a reference
to its callee. Two calls on the same line expose a second problem. Even an
accurate line number cannot tell an editor which token to select.

The earlier recommendation was to remove multi-line references immediately
(Option A). On the baseline input, this filter discarded 97.2% of references and
still admitted some unmeasured spans.

## Phase 1 implementation status

The Rust engine collects direct call positions only for
`snapshot --profile full --format scip`. The [snapshot contract](../snapshot-format.md#reference-positions)
describes the supported calls and omission counters. Agent commands do
not request or cache these positions. The [local benchmark](../../bench/scip/README.md)
compares agent workflows separately from SCIP export. The broader
[performance gates](#performance-gates) still apply.

On this repository at `99c926c124d4`, the Phase 1 build `67838a3c5` emitted
**36,033 reference occurrences**. Each reference fit within one source line.
With references removed, the Phase 1 and baseline indexes matched across
all 1,718 documents, including 26,636 definitions and 213 implementation
relationships. Both runs reported the same seven partial parse failures.
Native NDJSON and compact NDJSON each matched the baseline byte for byte.

The Phase 1 export skipped references without a measured token, including
imports and type uses. The omission note counted 44,709 relations with a target
but no usable site and 735 without a target. Separately, it reported 418
omitted sites, 10 duplicates and no truncation at the 4,096-site limit
per source, target and relation type. The relation counts cannot tell us
how many source tokens went unrecognized.

The [direct call fixture](../../internal/cli/scip_sites_test.go) checked
all 31 language modes. Each produced two expected identifier ranges for
one native call edge and ignored a matching spelling in a comment. These
62 occurrences exercise specific examples. Scope checks vary by language,
and a measured position does not increase confidence in the resolved target.

### Phase 1 agent performance on large repositories

**No agent regression reproduced with collection off.** On 24 December
2026 we compared the pre-Phase 1 Go host and Rust engine at `99c926c124d4`
with the frozen Phase 1 build for `67838a3c53cc`. All 254 pairs (508 CLI
invocations) matched on JSON after removing timing fields. Every cold
index pair matched on cache and SQLite store bytes. These measurements
cover full-profile agent commands only. They do not test the default
`fast` query profile, SCIP export cost, later phases or agent opt-in.

Median seconds, reference → Phase 1, on three pinned one-commit checkouts.
The first two columns of timings use four pairs per project. Worktree
columns use two pairs for Django and TiDB and four for Prometheus.

| Project | Indexed files | Cold index | Warm HEAD query | Clean worktree | Edited worktree |
|---|---:|---:|---:|---:|---:|
| Django | 3,500 | 30.03 → 26.11 | 3.77 → 2.97 | 73.13 → 68.53 | 74.27 → 58.42 |
| TiDB | 5,692 | 63.64 → 64.93 | 9.47 → 7.97 | 48.63 → 54.90 | 39.56 → 35.39 |
| Prometheus | 1,489 | 13.59 → 13.81 | 2.55 → 2.86 | 9.31 → 9.00 | 9.44 → 9.82 |

**A clean checkout did not guarantee cache reuse.** Both builds selected
384 files for an uncached worktree snapshot on all three projects under
their normal ignore policies. Only a separate two-pair Prometheus test
with narrower inputs demonstrated a verified hit and a one-file edit
overlay. This existing fallback accounted for much of the user-visible
delay. Its cause was not isolated.

The small samples and changing machine load make the apparent gains
and losses unreliable. The TiDB clean-query increase of 12.9% fell to
−0.6% in 20 additional pairs (34.82 → 34.62 seconds). The initial p95
flags for Django impact, TiDB context and Prometheus edited queries all
cleared on 20-pair repeats. The [large-repository results and reproduction
instructions](../../bench/scip/large.md) include CPU time, peak RSS, response
sizes, coverage limits and the modified-policy measurements. Rerun the
[performance gates](#performance-gates) on each new candidate.

## Baseline before Phase 1

The baseline uses the Go host and Rust companion built from `main` at
`99c926c124d4` and this repository's committed tree at the same revision.
The comparison uses decoded full-profile SCIP indexes. A temporary build
added only a check for equal start and end lines in the evidence loop.

| SCIP on the same input | Baseline export | Option A |
|---|---:|---:|
| Reference occurrences | 63,074 | 1,760 |
| Definition occurrences | 26,636 | 26,636 |
| Implementation relationships | 213 | 213 |
| Relations with a target but no usable evidence | 5,977 | 67,287 |

The filter removed 97.2% of references. Markdown accounted for 1,093 of the
1,760 survivors. After removing only the wide references from the baseline
in memory, all 1,670 documents containing symbols or occurrences matched the
filtered build. The omission note counts relations. One relation can have
several occurrences, some of which may survive a filter.

The baseline native stream explains the wide ranges.

| Full-profile `CALLS` measurement | Count |
|---|---:|
| Relations | 44,415 |
| Evidence entries | 44,448 |
| With a position | 43,970 |
| Same file and line span as the source symbol | 43,776 |
| Narrower and contained in the source span | 185 |
| Positioned without a matching source symbol | 9 |
| Without a position | 478 |

Of positioned entries, **99.56% match the enclosing span**. Equality alone
cannot establish how a one-line position was obtained. Fourteen relations
already carry multiple evidence entries, all involving render sites. The
November 2026 measurement at `0e6bbba3` found zero narrower entries.

The graph reported seven partial parse failures in vendored Tree-sitter
`array.h` headers. These figures describe emitted records in this repository.
They do not measure recall or generalize to every language. Target resolution
also remains independent of position accuracy. For example, 1,018 `CALLS`
edges used `name_only` resolution and 3,686 used `type_inferred`.

### Where the baseline lost positions

- [The shared scanner](../../rust/graph-core/src/shared/relations.rs)
  had token byte offsets and lengths. `scan_names_with_sites` reduced them
  to names and could keep the first line per name. [Svelte and Astro](../../rust/graph-core/src/edges/full_calls.rs)
  used this path. Two calls on successive lines in a Svelte fixture yielded
  only the first line. Three calls in a Rust function yielded one body span.
- [Go direct calls](../../rust/graph-core/src/edges/full_go.rs) ignored
  the block offset and iterated the name map's keys. [Receiver calls](../../rust/graph-core/src/edges/full_go/receivers.rs)
  deduplicate receiver and method pairs. In a Go fixture, two calls on one
  line shared one occurrence. A goroutine also produced overlapping
  `CALLS` and `ASYNC_CALLS` occurrences.
- [The host](../../internal/sem/provider.go) and [standalone Rust writer](../../rust/graph-core/src/lib.rs)
  keep the first relation per source, target and type. Emitting a duplicate
  edge for each match would lose later sites. [JSX renders](../../rust/graph-core/src/edges/jsx.rs)
  already collect and merge sites before that boundary.
- [The SCIP encoder](../../internal/sem/compact_snapshot.go) emitted one
  reference per positioned evidence entry and covered every inclusive line
  in the span. The [native evidence model](../../rust/graph-core/src/model.rs)
  has no columns. The encoder already declares UTF-8 byte columns and builds
  implementation relationships independently of reference occurrences.

## Option D rollout

### Phase 1 — Direct calls across shared scanner paths, SCIP only

Budget **4–7 weeks total** for one engineer familiar with the host and
Rust engine, including fixtures and benchmarks. The first milestone proves
the complete path from a token to a decoded SCIP occurrence. Each subsequent
row adds coverage to the same release. The estimates are incremental.

| Milestone | Languages | Work included | Estimate |
|---|---|---|---:|
| First working export | Go, Rust | Shared token ranges, Go resolution, private transport, SCIP encoding and performance baseline | 2–3 weeks |
| Common direct calls | Java, C#, Kotlin, Scala, Groovy, Swift, Zig, Lua, R, Perl, Ruby, Elixir, Objective-C | Verify unqualified calls such as `f()` against each language's masking and declaration rules | 2–3 days |
| Scripts and components | JavaScript, TypeScript, Vue, Svelte, Astro | Map script offsets back to the file, preserve repeated calls and distinguish script and render sites | 2–4 days |
| Dedicated resolvers | C, C++, Python, F# | Carry shared matches through each resolver, including reconstructed blocks and scope checks | 3–5 days |
| Additional call forms | Dart, SQL, Bash, Zsh, Clojure, ClojureScript | Preserve ranges where module or syntax passes handle ordinary calls, including shell commands and Lisp forms | 3–5 days |
| Namespace resolution | PHP | Keep shared token offsets through function import and namespace selection | 1–2 days |

The [full-profile dispatcher](../../rust/graph-core/src/edges.rs) routes
30 language modes through `scan_names` or `scan_names_with_sites`.
PHP is the 31st mode in scope. Its `scan_php_names` uses the same lower-level
`bare_calls` tokenizer. Reaching the scanner alone does not guarantee a
position. [Module resolution](../../rust/graph-core/src/edges/module_calls.rs)
can consume a call before the shared scan, and [additional call forms](../../rust/graph-core/src/edges/call_forms.rs)
can introduce a name after it. Capture the token in the pass that recognizes
the call. Limit this phase to direct calls the engine already resolves.

#### Implementation

1. Pass an explicit, default-off request for sites from the
   [SCIP command path](../../internal/cli/root.go) through the
   [Go host](../../internal/sem/rust_provider.go) to the
   [private Rust protocol](../../rust/graph-core/src/provider.rs).
   Limit it to `snapshot --profile full --format scip`. A full profile alone
   must never opt in. SCIP already bypasses the public record caches.
   Require the companion to acknowledge support. Surface missing support
   explicitly rather than silently treating old spans as measured sites.
2. Preserve every supported direct callee token when requested.
   Start with Go and ordinary Rust calls, then extend the fixtures and
   resolution paths in the order above.
   Map block-relative bytes to the original file using the block origin
   and a shared line index. Keep zero-based UTF-8 byte columns and an
   exclusive end. Skip a site if a transformation lost its source mapping.
3. Associate each site with its resolved target before collapsing names.
   Only share resolution across sites when the binding is the same.
   Retain one graph edge and its existing metadata. Accumulate distinct
   sites in source order within an owner or file, then flush before edge
   deduplication. Avoid a repository-wide map of source or evidence.
4. Carry optional ranges privately to SCIP without expanding ordinary
   evidence records. Emit one occurrence per distinct document, range,
   target and role. Collapse coincident sync and async projections while
   preserving both native relations. Preserve definitions, metadata and
   implementation relationships. A missing range must never become a
   guessed token, even on a one-line declaration.
5. For the measured export, omit unsupported reference sites and document
   the coverage change in the [snapshot contract](../snapshot-format.md).
   Count relations with no usable site separately from known duplicate,
   omitted or truncated sites. A missing position gives no basis for
   guessing how many references were missed. Keep the existing single JSON
   omission note on stderr. Publish coverage by language and relation family.

#### Exit criteria

For every language in the table, decode a fixture with two calls to the
same target and assert both identifier ranges and one native edge. Include
a negative case per language where a matching spelling is not a call.
Report missing and misplaced sites separately for each language. A passing
Go fixture cannot stand in for a language that uses the same scanner.

Across the suite, compare ranges against expected tokens for `f(); f()`,
calls on different lines, nested scopes, aliases,
comments, strings, UTF-8 prefixes, CRLF, top-level calls and mixed script
and render evidence. Cover a ninth and a much larger repeated call.
[The existing evidence helper](../../rust/graph-core/src/edges.rs) caps
some arrays at eight. Use a separate bounded site buffer with explicit
overflow accounting. Never silently inherit that limit or claim exhaustive
coverage after truncation. Test head and worktree inputs and the performance
gates below before shipping.

### Phase 2 — Receivers, indirect calls and specialist scanners

Full Rust-backed SCIP export now measures additional forms where the
resolver can associate an identifier with a target. The
[reference contract](../snapshot-format.md#reference-positions) lists the
supported forms and the omission counters.

- Go receiver and interface calls, qualified imports, and function and
  method values can carry positions. One interface call can still have
  several plausible targets at the same location.
- Additional call forms include JavaScript and TypeScript callbacks,
  namespace and awaited calls, Python attributes, Python and TypeScript
  constructors, Julia and Erlang calls, and Haskell and OCaml applications.
- JSX and template identifiers can coexist with script calls on a single
  relation. `CALLS` and `ASYNC_CALLS` each retain up to 4,096 distinct
  positions per source and target. An awaited call can survive even when
  the ordinary call list is full. Coincident projections collapse when
  document, range, target and role agree.
- Go and C field accesses can distinguish reads and writes. Explicit
  hierarchy references and simple signature types are covered for selected
  languages. Arbitrary type expressions and import declarations remain
  outside the coverage guaranteed by these examples.

Once the full Rust companion acknowledges measured positions, the single
[omission note](../snapshot-format.md#reference-positions) uses
`entire-graph-scip-omissions/v2`. Its missing-evidence count covers
relations with a target but no measured token. The Go rollback, `fast`
and `syntax-only` exports retain v1 and its line-evidence semantics.
The native snapshot schema is unchanged.

The host merges batches for the same relation, keeps the earliest
distinct ranges in source order and reports duplicates and overflow.
It counts measured positions without a surviving native relation as
omitted. Where a specialist scanner finds competing targets for one
spelling, it can withhold and count the ambiguous applications while
preserving the native edges.

For example, Julia's native resolver can select the nearest same-file
overload by name alone. The [Julia regression tests](../../rust/graph-core/tests/scip_positions/specialists.rs)
cover two calls with different arities that share this hint. SCIP keeps
both ranges out of the index and counts two omitted sites. A globally
unique target in another file still gets a measured reference.

The [decoded Phase 2 fixtures](../../internal/cli/scip_families_test.go)
matched all 100 labeled references, with zero missing or misplaced. The
set includes 54 call, value and template examples, two calls through a
committed symlink, ten field accesses, 26 hierarchy or signature sites
and eight calls around shadowed names in Rust, Svelte and Vue.
`TestSCIPNestedBindings` also checks that three ambiguous TypeScript
receiver calls are omitted. These checks supplement the 62 Phase 1
direct-call labels. Repository-wide recall remains unknown. A precise
position does not establish that the resolver chose the right target.

On the repository at `87b41c928`, the `ecac896b3` release build (SHA-256
prefixes `b2d9d28d2ba5` for Go and `da2c51ee82a0` for Rust) emitted
78,963 references versus 64,134 in the unmodified export. Its SCIP bytes
matched the earlier Phase 2 build at `a1d630940` on this input.
All reference ranges were in bounds on a single line
at UTF-8 byte boundaries, with no duplicate occurrences. After removing
references, decoded SCIP matched across 1,733 documents, including 27,040
definitions and 215 implementation relationships. Native NDJSON
(80,049,582 bytes) and compact NDJSON (18,661,429 bytes) each matched
the baseline byte for byte.

The v2 note reported 10,378 relations with a target but no measured
identifier, including 1,769 of 45,172 calls and 5,573 imports. The
baseline v1 count of 6,047 used the less restrictive line-evidence
criterion. Both builds reported 753 relations without a target. The v2
note counted 560 omitted sites, 5,173 duplicate sites and zero truncated
sites. A relation can represent several calls, so counting relations
without positions cannot tell us how many individual tokens were missed.

After the Julia overload fix, build `ea06d91bb` (Rust `cc1c015b05cf`)
produced byte-identical SCIP and v2 omission output on this pinned
repository. On the Julia fixture, two incorrect references became two
omitted sites and the native call edge stayed the same.

In a [separate full SCIP export test](../../bench/scip/profile.md) at
`a1d630940`, a single Go file with 32,768 calls on one edge took
913 → 1,024 ms at the median over four pairs. The export kept the first
4,096 positions and reported 28,672 truncated. The Rust response grew by 63,560 bytes
and median companion peak RSS rose from 61.4 to 66.3 MiB. The per-edge
cap does not bound memory across many distinct edges. These measurements
apply only to export.

#### Agent performance after Phase 2

The [integrated comparison](../../bench/scip/integrated.md) tested
`a1d630940` against `87b41c928` with collection off for agent commands.
All 198 agent pairs matched on JSON after stripping timings. All 12 cold
index pairs matched on SQLite and total cache bytes. Three initial p95
increases cleared on 20-pair repeats. Context p95 was still 11.2% higher,
below the 15% threshold. Verified clean-query p95 changed by −6.7% on
the repeated-call fixture and +0.2% on medium.

No regression reproduced under these gates. Among the large repositories
only Prometheus was rerun, with two pairs per command. Cold indexing
took 20.17 → 21.93 seconds (+8.7% against a 39.0% noise threshold).
Both builds fell back to 384 files for worktree queries. This limited
sample cannot exclude a smaller regression on large repositories.

The [follow-up timings](../../bench/scip/integrated.md#verification-after-review)
compare `ecac896b3` with `87b41c928` and predate the Julia and exporter fixes.
All 108 additional agent response pairs matched after timing
fields were stripped. All six cold index pairs matched on cache and store
bytes. This check covered the repeated-call fixture and Prometheus.
The initial incoming-call p95 flag cleared on 20 pairs. Prometheus
impact rose 35.5% in two pairs and 0.9% in 20 more. High machine load
and wide noise thresholds limit the conclusions.

#### Validation with the upstream SCIP CLI

The [index checks and reproduction steps](../../bench/scip/validation.md)
compare `ea06d91bb` with the corrected exporter. Source and symbol checks
found 35 occurrence ends and 1,795 enclosing ranges past EOF, plus 47
Django references to local symbols in other documents. The exporter
now bounds those ranges and omits the inaccessible references. The
earlier byte comparisons apply only to the builds named above.

| Corrected exports | Upstream `scip snapshot --strict` | Upstream `scip lint` | Locally patched lint |
|---|---:|---:|---:|
| Full Rust, including Django, TiDB, Prometheus and Redis | 17/17 | 10/17 | 17/17 |
| Separate Go rollback checks | 5/5 | 4/5 | 5/5 |

The unmodified linter reported 8,073 diagnostics across seven Rust-backed
indexes and eight on one Go index. Each referred to a cross-document
relationship whose target existed. The local control collected definitions
from every document before checking relationships and scoped local IDs to
their document. Strict rendering alone cannot verify symbol resolution.

### Phase 3 — Decide whether agents benefit

**Keep current agent behavior.** The [annotation experiment](../../bench/scip/agent_sites.md)
compared 66 fixed Go callers in 24 fresh processes using the initial
Phase 2 companion. Both measured prototypes recovered all 514 labeled
tokens and 66 correct first lines. Current recovery chose 65 correct
first lines and reported 259 sites by counting matching lines, missing
same-line repeats and including one shadowed call.

| Median annotation time | Current | On demand | Stored positions |
|---|---:|---:|---:|
| Incoming neighbors | 2.01 ms | 97.22 ms | 3.02 ms |
| Impact | 2.14 ms | 97.19 ms | 0.67 ms |

These timers exclude graph lookup and rendering. On demand used a fresh
single-file SCIP export. The separate SQLite prototype took 98.71 ms
to build including collection and occupied 16,384 bytes. The faster
impact annotation does not establish an end-to-end win. Neither prototype
changes production records, caches or output budgets. Reconsider opt-in
only after agreeing on latency, memory and storage limits and testing
integrated lookup, upgrade and rebuild costs on real repositories.

#### Constraints for a future agent experiment

Today [incoming neighbors](../../internal/cli/neighbors.go) and
[impact callers](../../internal/cli/impact.go) take the first ordinary
`call_site` and [search the source](../../internal/cli/callsite.go) for a
likely call line. They already use some template sites directly. Measured
ranges could identify repeated calls precisely and avoid the token search.
Neighbors still needs source for guards and context. Preserve the enclosing
span for those windows, the outgoing definition location and impact's
bounded summary. Keep the current fallback for legacy or uncovered records.
Do not change ranking, caller counts, edge identity or symbol IDs.

Compare the current behavior with collecting sites only for requested
callers and with persisting them at index time. Measure the cost of reopening
source and recovering scope in the on-demand design. For persisted sites,
include the cost of every index build, cache miss, store read and rebuild
after upgrade. Keep collection confined to SCIP unless an agent variant
shows a navigation or latency benefit within the agreed budgets.

Only the persisted or public variant needs a public format decision.
Use an optional range field and feature marker under [ADR 0001](0001-ga-schema-contract.md).
Keep the existing context fields meaningful and readable by older clients.
Extend compact encoding and decoding together, accept old five-field
evidence tuples, and verify native/compact projection and hash parity.
Test exact schema cache invalidation, SQLite selection, working-tree reuse
and old-reader behavior. A range alone requires no identity revision.

## Performance gates

The following sizing exercise estimates **payload only**. On the pinned Go
sources, select `CALLS` with `exact` or `package` resolution and `call_site`
evidence. Use the Go parser to match file, physical function declaration
line span and written name. Count call expressions with an identifier
callee in the function body, excluding nested function literals. Of 20,559 keys, 17,926 matched
26,714 candidate tokens. The 2,633 unmatched keys are outside this estimate.
This counts spellings without rechecking bindings.

- 4,340 matched keys had repeated calls. The median was one site, p95 was
  four, p99 was seven and the maximum was 39. There were 367 additional
  tokens on the same line as the preceding match.
- Encoding one extra `,"sites":[[line,col,endLine,endCol],...]` per matched
  key as compact JSON with zero-based positions added 605,152 raw bytes.
  Capping at eight affected 84 keys and saved 9,880 bytes. This says little
  about peak heap, decoding cost, SQLite size or wall time. Those require
  an implementation and measurements.

Use the [pinned benchmark repositories](../benchmarks.md) plus this tree
and a high-repetition fixture. Compare baseline, feature compiled but off,
SCIP enabled and each candidate agent design on identical source revisions,
hardware, worker counts and policies. Alternate run order, use fresh
processes, separate cold and warm caches and report sample counts and
variation. Establish baseline noise before choosing regression thresholds.

| Path | Measure and gate |
|---|---|
| Ordinary agent use | Compare cold full indexing, warm `query`, `def`, `neighbors`, `impact` and `context`, verified clean worktrees and edits. Report median and p95 latency, peak RSS, cache/store bytes and response bytes. Block rollout on reproducible regression beyond baseline noise with sites off. |
| Provider and export | Time scanning, resolution, transport, decoding and SCIP encoding separately. Measure host and companion memory, bytes crossing the pipe, output size, truncation and peak memory on a large file. The encoder retains the index. Keep provider buffering bounded and test cancellation. |
| Agent opt-in | Compare accurate caller locations, same-line multiplicity, unnecessary source reads and time saved against index and lookup costs. Agree on latency, memory and storage limits before enabling the feature. If the benefit is unclear, retain SCIP-only collection. |

Assert unchanged ordinary NDJSON and compact records, deterministic worker
ordering, stable IDs and unchanged graph results on fixed inputs. Keep
`fast` evidence-free and `syntax-only` free of calls. Test the disabled path
even on warm cache hits. Do not use a smaller SCIP file as evidence of a
faster interactive query.

## Alternatives and scope

- **A — keep only single-line evidence.** About one to two engineering days
  for a containment patch with tests and documentation. It still admits
  unmeasured one-line declarations and loses most references.
- **B — document wide spans.** Useful while the work is pending. Consumers
  can discard the stderr warning and trust the wrong location.
- **C — reuse CLI token recovery.** Reject for interchange. The first
  plausible spelling can be a different binding, and rescanning adds work.
- **D — measure at resolution time.** The phase 1 estimate includes all
  six milestones above. Broader resolution and optional agent integration
  require separate estimates.

## Reproducing the baseline

Use a checkout and build of `99c926c124d4` with the companion beside
the host. Markdown contributes references, so the revision matters.

```sh
mise run build
export ENTIRE_GRAPH_ENGINE=rust
./entire-graph snapshot --repo . --profile full --format ndjson > graph.ndjson
./entire-graph snapshot --repo . --profile full --format scip > index.scip 2> omissions.json
python3 - <<'PY'
import collections, json
symbols, counts = {}, collections.Counter()
with open("graph.ndjson", encoding="utf-8") as stream:
    for line in stream:
        row = json.loads(line)
        if row.get("record_type") == "symbol":
            symbols[row["id"]] = (row.get("file_path"), row.get("start_line"), row.get("end_line"))
        if row.get("record_type") != "relation" or row.get("type") != "CALLS":
            continue
        counts["relations"] += 1
        source = symbols.get(row["from_id"])
        for e in row.get("evidence") or []:
            counts["entries"] += 1
            path, start, end = e.get("file_path"), e.get("start_line"), e.get("end_line")
            if not path or not start:
                counts["unpositioned"] += 1
                continue
            counts["positioned"] += 1
            if not source:
                counts["no_source_symbol"] += 1
            elif source == (path, start, end):
                counts["same"] += 1
            elif end and path == source[0] and source[1] <= start <= end <= source[2]:
                counts["narrower"] += 1
            else:
                counts["other"] += 1
print(counts)
with open("omissions.json", encoding="utf-8") as note:
    print({k: v for k, v in json.load(note).items() if k.startswith("emitted_")})
PY
```

To repeat Option A, add `evidence.StartLine != evidence.EndLine` to the
skip condition in the reference loop in `SCIPSnapshotEncoder.marshalIndex`,
rebuild the host and run the same SCIP command against the unchanged commit.
Compare decoded documents and the omission notes. Do not filter by source
symbol span equality, which would also discard measured one-line sites.
