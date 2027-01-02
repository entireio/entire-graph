# Public fixture parity

The family-parity workflow builds the old CLI and companion from
`e21ebc2a567b5bdbf66ff766fa90372972312d44` in a separate directory.
The CLI adapter is compiled with each tree's own packages. The old
process proves that it can reject invalid selectors before running with
selection off. The current process has no selector.

To reproduce the workflow with an existing local copy of that commit,
run from the repository root with a built candidate companion.

```sh
work=$(mktemp -d)
mkdir "$work/src" "$work/reference"
git archive e21ebc2a567b5bdbf66ff766fa90372972312d44 | tar -x -C "$work/src"
cp tools/phase1/replay.go "$work/src/tools/phase1/"
(cd "$work/src" && python3 -B scripts/graph-core.py build "$work/reference" &&
  go build -o "$work/reference/replay" ./tools/phase1)
python3 -B tools/phase1/compare.py --reference "$work/reference" --jobs 4 \
  --core "$PWD/standalone-graph" --output "$work/replay"
python3 -B tools/phase1/gate.py --public-only "$work/replay"
```

The workflow partitions the same ordered input list with `--shard 1/4`
through `--shard 4/4` at the gate. Each of the four selections runs in four
parts. For example, the first gate consumes replay shards 1, 5, 9 and 13
of 16. It checks the companion digest and ordered input list of each part
before applying the same profile, cache and ledger checks to the group.
The commands above build the replay executable locally. CI builds it once
and passes the verified executable with `--worker`.

Use `--only probe/javascript/three-level`
on the first command for local investigation. The gate requires the full
selection for its shard and all three profiles per input.

The historical repository witnesses record earlier decisions. They are
outside the public replay and make no claim about current performance or
repository licensing.

## Maintaining the reference

The fixed commit is the independent implementation used to review the
ledger. Keep it fixed across ordinary changes to the shipping core. Only
the replay adapter is copied over it. Keep that adapter buildable with
both trees and use each tree's own host, revisions and companion.

If an incompatible build or schema change requires a new reference,
review the replacement separately. Verify its provenance and independence,
update the pinned workflow commit, these instructions, the adapter and
its checks together. If the replacement has no selector, replace the
selector probe with a positive check of the reference implementation.
Compare old and proposed references on every public fixture and profile.
Audit every changed event and update approved keys with the reason for
each change before accepting the new baseline. Never substitute a second
invocation of the candidate or accept an empty comparison.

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
from summary import events, fixture_rows

for row in fixture_rows(Path(sys.argv[1])):
    for change in events(row):
        print(json.dumps(change, sort_keys=True))
PY
```

Judge each new shape with a compiler or toolchain. Add a minimal test and a
decision in the ledger. For an approved improvement, assign each affected
`key` from the inspected output to that decision under `decisions` and keep
existing `selectors` as historical evidence. New entries use an empty map. Retire obsolete keys
only after checking why their events disappeared. Each key hashes a single
canonical event including the input, profile, stage, direction and exact
record or diagnostic. Order differences identify the moved records.
Repeated records keep distinct positions.

The legacy labels `unset` and `all` identify reference and candidate in the
reviewed evidence. Both builds run fresh and warm on both commits for all
three profiles. Compare ordered bytes and diagnostics after removing exactly
one index-hit progress line on a warm read. The reference cache must agree
before replacing only its verified header identity with the current revision.
The candidate cache must match its own fresh stream. Missing, duplicate or
unexpected ledger events fail the gate.
