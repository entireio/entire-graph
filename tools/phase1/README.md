# Phase 1 replay

Run from the repository root with a built Rust companion and Python 3.11 or newer.
Use a fresh output directory outside the checkout.

```sh
work=$(mktemp -d)
python3 -B tools/phase1/compare.py --selectors --jobs 4 \
  --core "$PWD/standalone-graph" --output "$work/replay"
python3 -B tools/phase1/gate.py --public-only "$work/replay"
```

The workflow partitions the same ordered input list with `--shard 1/4`
through `--shard 4/4` at the gate. Each of the four selections runs in four
parts. For example, the first gate consumes replay shards 1, 5, 9 and 13
of 16. It checks the companion digest and ordered input list of each part
before applying the same profile, selector and ledger checks to the group.
The commands above build the replay executable locally. CI builds it once
and passes the verified executable with `--worker`.

Use `--only probe/javascript/three-level`
on the first command for local investigation. The gate requires the full
selection for its shard and all three profiles per input.

## Checking the whole ledger

Every active heading must own a public event or a distinct
[repository witness](../../rust/graph-core/src/next/notes/repository-witnesses.json).
Public CI checks the bindings and replays the public fixtures in four groups.
It cannot replay the private repositories. To check every decision locally, use
the pinned cohort with the same companion as the public run. Follow
[repos.py](repos.py) and run `repos_report.py` to produce the summaries and deltas.

```sh
python3 -B tools/phase1/gate.py --repos "$private" "$work/replay"
```

For a repository-only decision, review the fresh difference and store the digest
from `gate.repository_key(event)` for an event yielded by `shapes.repo_events`.
The digest binds the input, profile, stage, direction, family and record or
diagnostic. Keep the raw evidence private. Replace the digest with public keys
when adding a reproducer. If no difference remains, mark the decision
`**Resolved**` and remove its bindings. Use `**Equivalent**` only for
`shared-order-` entries backed by public permutations of byte-identical records.

## Reviewing a change

Each entry in [differences.jsonl](../../rust/graph-core/src/next/notes/differences.jsonl)
maps one fixture and profile to approved headings in the
[difference ledger](../../rust/graph-core/src/next/notes/differences.md).
An absent entry means exact equality is required. Run the following from
the repository root to inspect the events that produced a failing key.

```sh
PYTHONPATH=tools/phase1 python3 -B - "$work/replay" <<'PY'
import json, sys
from pathlib import Path
from gate import selector_keys
from summary import events, fixture_rows

for row in fixture_rows(Path(sys.argv[1])):
    for change in events(row):
        print(json.dumps(change, sort_keys=True))
    if any(run.get("Difference") for run in row["Runs"].values()):
        print(row["ID"], row["Profile"], selector_keys(row))
PY
```

Judge each new shape with a compiler or toolchain. Add a minimal test and a
decision in the ledger. For an approved improvement, assign each affected
`key` from the inspected output to that decision under `decisions` and
record the inspected `selectors` for both fresh stages. Retire obsolete keys
only after checking why their events disappeared. Each key hashes a single
canonical event including the input, profile, stage, direction and exact
record or diagnostic. Order differences identify the moved records.
Repeated records keep distinct positions.

Both fixture and repository replays force the old engine with
`ENTIRE_GRAPH_NEXT=off` and the new core with `ENTIRE_GRAPH_NEXT=all`.
Fixture replay keeps the historical label `unset` for the old engine in
selector results, cache keys such as `unset-warm` and its cache directory.
Keeping that label preserves reviewed records even when the default changes.

A selector value of `same` means both streams matched. Otherwise `unset`
or `all` identifies the matching stream. A mixed result records the
directional event keys against the old engine. Cached output
must match fresh output on each route and revision. Only the single
index-hit progress line is removed.
The gate rejects additional or missing events and unapproved decisions.

For each revision and profile where the engines differ, the selector check
also enables a family absent from the fixture. Its output must equal the
reference snapshot. The runner then adds an unrelated source file in that family
and compares two fresh worktree snapshots, one with the family selected and
one with the switch set to `off`. This catches changes to unselected languages
during a mixed request. The temporary file must appear in the inventory and
is removed before the next replay.
