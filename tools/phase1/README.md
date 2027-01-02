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

## Built-in name fixtures

Run `python3 -B tools/phase1/builtin_calls.py ./entire-graph` with a matching
companion. This generates a temporary file per dialect and verifies exact
same-file targets for the Go and script name lists plus a control. Each
fixture uses ordinary function identifiers, omitting reserved or syntactically
unavailable spellings listed in `RESERVED` and `LOWERCASE`. Separate probes
exercise imports, package shadowing, associated functions and construction.
The same command also checks call selection in mixed requests, including
recursive calls in projected files and unselected Go and C# inputs. The
family parity build runs it before sharding the fixture replays.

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

A selector value of `same`, `unset` or `all` identifies which stream the
individual family matched. A mixed result records the directional event
keys against the unset stream. Cached output must match fresh output on
each route and revision. Only the single index-hit progress line is removed.
The gate rejects additional or missing events and unapproved decisions.

For each revision and profile where the engines differ, the selector check
also enables a family absent from the fixture. Its output must equal the
unset snapshot. The runner then adds an unrelated source file in that family
and compares two fresh worktree snapshots, one with the family selected and
one with the switch unset. This catches changes to unselected languages
during a mixed request. The temporary file must appear in the inventory and
is removed before the next replay.
