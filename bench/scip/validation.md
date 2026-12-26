# Checking the SCIP indexes

On 24 December 2026 we ran upstream `scip lint` and `scip snapshot --strict` on
17 full Rust-backed exports for [RFD 0006](../../docs/adr/0006-reference-positions.md),
before and after the exporter fixes. **Strict snapshots passed on all 17.
Upstream lint failed on seven.** All 8,073 diagnostics on the corrected
indexes referred to cross-document relationships whose targets existed.
A separate check of source bytes and local symbol scope found two exporter
bugs and confirmed their fixes.

## What changed

The exporter could place a whole-line endpoint beyond the last byte,
including on a final line without a newline. In Prometheus,
`.github/ISSUE_TEMPLATE/bug_report.yml` ends at `74:0` but an enclosing range
ended at `75:0`. The exporter now bounds definitions, enclosing ranges and
line-based fallback references at EOF. An unterminated last line ends at its
UTF-8 byte length. Empty files have only the zero-width range at `0:0`.

In Django, a call to `re.search` in `django/core/validators.py` pointed to
`local 0` from a different document. Twelve references had no matching local
definition. Another 35 matched unrelated locals with the same number.
The exporter now counts all 47 sites as omitted. The native graph keeps
its original edges.

## Full Rust exports

Arrows compare the exporter at `ea06d91bb` with the corrected build.
We used Go hosts with SHA-256 prefixes `b2d9d28d2ba5` and `a52171d50e91`,
both paired with Rust companion `cc1c015b05cf`. The last two columns count
out-of-bounds occurrence ends and enclosing ranges in the initial exports.
Both counts fell to zero in every corrected index. After the separate
rollback fix, host `6119529a1771` reproduced all 17 corrected Rust-backed
indexes and their omission notes byte for byte.

| Input | Documents | Occurrences | Upstream lint diagnostics | Invalid ends before | Invalid enclosures before |
|---|---:|---:|---:|---:|---:|
| Django `cf889381ffe` | 3,500 | 114,970 → 114,923 | 5,123 → 5,186 | 16 | 406 |
| TiDB `a173f34d475` | 5,692 | 714,798 | 2,008 → 2,311 | 14 | 127 |
| Prometheus `a718c789d79` | 1,489 | 123,176 | 442 → 406 | 2 | 404 |
| Redis `44a6a9f5ef9` | 1,721 | 82,095 | 40 → 147 | 0 | 289 |
| Graph `99c926c124d` | 1,718 | 104,332 | 15 → 5 | 1 | 186 |
| Graph `87b41c9285b` | 1,733 | 106,003 | 14 → 10 | 1 | 186 |
| Graph `ea06d91bb76` | 1,759 | 107,356 | 10 → 8 | 1 | 186 |
| Repeated, medium and stress | 63 | 21,284 | 0 | 0 | 0 |
| Seven worktree fixtures | 76 | 345 | 0 | 0 | 11 |
| Total | 17,751 | 1,374,359 → 1,374,312 | 7,652 → 8,073 | 35 | 1,795 |

The [locked inputs](../repos.lock.json) include the three [large benchmark
repositories](large.md) plus Redis. The three Graph checkouts use the same
exporter on different inputs. The remaining inputs were the [repeated and
medium fixtures](README.md#method-and-gates), the [32,768-call file](profile.md)
and seven focused worktree fixtures for language coverage, aliases,
mixed syntax, shadowed bindings and Julia overloads. Counts include repeated
source files across different checkouts.

All symbol records and 19,517 relationships stayed identical. The corrected
exports changed 1,830 definition ranges and removed the 47 Django references.
Each strict run rendered all expected documents. Occurrence marker counts
matched the protobuf in every document.

## Why upstream lint failed

The [pinned CLI](https://github.com/scip-code/scip/blob/a554fa9298e9406e7c3afba8aaf379c6418f7e60/cmd/scip/lint.go#L71-L85)
registers one document's symbols, then checks its relationships before visiting
the next document. A valid target in a later document looks missing.
Go map iteration order varies. The same Prometheus index produced 333 and 442
diagnostics in two runs. This explains why the table’s diagnostic counts
can rise after a fix. [Upstream PR 545](https://github.com/scip-code/scip/pull/545)
addresses the ordering issue.

A separate run with only the ordering fix exposed another issue in Django.
Both `tests/generic_inline_admin/tests.py` and
`tests/modeladmin/tests.py` define a `local 1` related to the same global
`get_exclude` symbol. [Local symbols belong to their document](https://github.com/scip-code/scip/blob/a554fa9298e9406e7c3afba8aaf379c6418f7e60/scip.proto#L188-L190).
The [duplicate check](https://github.com/scip-code/scip/blob/a554fa9298e9406e7c3afba8aaf379c6418f7e60/cmd/scip/lint.go#L186-L200)
compares the two strings without considering the originating file.

To check each diagnostic, we decoded the unmodified index, recorded every
definition by path and symbol and resolved relationship targets after
reading all documents. We matched the exact diagnostic to a relationship
and required definitions for both endpoints. We also checked local IDs
against their own document, verified range order and UTF-8 byte boundaries,
and compared the rendered file set and per-document occurrence counts
against the index.

As a separate control, a local build of the linter registered symbols in
all documents first, included document paths in local relationship keys
and checked local occurrences against their own document. It rejected the
12 missing local targets in the original Django export. The tests included
a two-document cycle and an intentionally missing target to check that the
control still failed on a real error. The control passed all 17 corrected
indexes. The lint column reports the unmodified upstream CLI.

## Additional checks

The Go rollback exporter could emit an identical whole-line reference for
a call and its asynchronous edge. The corrected host `6119529a1771`
deduplicates references with the same range, target and roles. On Graph
`87b41c9285b` the full rollback export dropped 5,426 duplicates and 11
inaccessible local references, leaving 57,725 references.

Five rollback tests covered that checkout, a mixed-language fixture and
a repeated asynchronous call under all three profiles. Strict snapshots
passed for all five. After the fixes, upstream lint passed four. The eight
remaining diagnostics on Graph were cross-document false positives. The
document-aware control passed all five.

We also inspected 14 distinct historical indexes retained from earlier runs.
Strict snapshots rendered all 14. Upstream lint passed five and the
document-aware control passed nine. Rebuild old indexes to pick up the
exporter fixes.

## Reproduce the upstream checks

Use a fresh checkout of the source revision being indexed. Set `SOURCE` to its
absolute path and `BUILD` to the directory containing the paired release
binaries. Use a new output directory outside the source tree. The pinned CLI
includes the [strict snapshot fix](https://github.com/scip-code/scip/pull/541).
Build it once with Go 1.26 or later.

```sh
set -eu
out=$(mktemp -d)
out=$(cd "$out" && pwd)
git clone https://github.com/scip-code/scip.git "$out/upstream"
git -C "$out/upstream" checkout --detach a554fa9298e9406e7c3afba8aaf379c6418f7e60
(cd "$out/upstream" && go build -mod=readonly -o "$out/scip" ./cmd/scip)
```

Run both commands even if lint exits nonzero. For a working-tree fixture, add
`--worktree` to the export and use those exact bytes as the snapshot root.

```sh
run=$(mktemp -d "$out/check.XXXXXXXX")
ENTIRE_GRAPH_ENGINE=rust ENTIRE_GRAPH_RUST_BINARY="$BUILD/standalone-graph" \
  "$BUILD/entire-graph" snapshot --repo "$SOURCE" --profile full --format scip \
  --output "$run/index.scip" 2>"$run/omissions.json"
lint_rc=0
snapshot_rc=0
"$out/scip" lint "$run/index.scip" >"$run/lint.out" 2>"$run/lint.err" || lint_rc=$?
"$out/scip" snapshot --strict --from "$run/index.scip" --project-root "$SOURCE" \
  --to "$run/snapshot" >"$run/snapshot.out" 2>"$run/snapshot.err" || snapshot_rc=$?
printf 'lint=%s snapshot=%s\n' "$lint_rc" "$snapshot_rc"
test "$lint_rc" -eq 0 && test "$snapshot_rc" -eq 0
```

Use `ENTIRE_GRAPH_ENGINE=go` to check the rollback path. Inspect both
logs and the export's omission note. Rendering all emitted occurrences
cannot establish that every source reference was indexed or resolved to
the correct target.
