"""Group the private comparison evidence for review, without deciding verdicts.

python3 tools/phase1/shapes.py .local-comparison/phase1-close [--partial]

groups/index.jsonl contains structural signatures and counts. Filter the
corresponding groups/<family>.jsonl on "shape" to inspect every occurrence.
A location is the input ID, profile, stage and one-based NDJSON row. Probe IDs
map to fixtures.py, corpus IDs to compare.corpus(), repo IDs to the local
pin manifest. A stage outside STAGES compares the same engine fresh vs cached.

For shared rows, affected_families routes review to the languages of reordered
rows or the changed records in the same stream. Stream-level associations do
not assign causality. Where neither is available the list stays empty.

Signatures are a review aid, never an allow-list. A worker may split a group
after checking the source. Fixture events retain summary.py's exact wire keys
so even a single unexpected row in an accepted group can fail comparison.
"""

import argparse
from base64 import b64decode
from collections import Counter, defaultdict
from contextlib import ExitStack
import hashlib
from io import BytesIO
from itertools import groupby
import json
import os
from pathlib import Path
import re

from repos import require
from repos_report import LANG, STAGES
from summary import events, fixture_rows, spool


def encoded(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def fingerprint(obj):
    return hashlib.sha256(encoded(obj).encode()).hexdigest()


# Compound IDs carry a repository prefix, language, path, kind and name.
ENDPOINT = re.compile(r":(" + "|".join(map(re.escape, [*LANG, "file"])) + r"):")


def endpoint(value):
    match = ENDPOINT.search(value)
    if not match:
        return "external", "", ""
    language = match.group(1)
    if language == "file":
        return language, value[match.end() :], ""
    parts = value[match.end() :].split(":", 2)
    if len(parts) != 3:
        return language, "", ""
    path, kind, name = parts
    return language + "/" + kind, path, name


def expression(detail):
    # Preserve dispatch punctuation, qualification and argument structure.
    detail = re.sub(r"'[^']*'|\"[^\"]*\"", "str", detail or "")
    return re.sub(r"[\w$]+", "_", detail)[:96]


def describe(row):
    if row is None:
        return None
    result = {"record": row.get("record_type", "header")}
    for field in (
        "language",
        "kind",
        "type",
        "target_kind",
        "relation_scope",
        "resolution",
        "confidence",
        "provenance",
        "warning_codes",
    ):
        if row.get(field) is not None:
            result[field] = row[field]
    if result["record"] == "relation":
        a, src, caller = endpoint(row["from_id"])
        b, dst, callee = endpoint(row["to_id"])
        result.update(
            endpoints=[a, b],
            same_file=bool(src and src == dst),
            recursive=row["from_id"] == row["to_id"],
            same_name=bool(caller and caller == callee),
            reason=re.sub(r'["\x27][^"\x27]*["\x27]|\b\d+\b', "_", row.get("reason", "")),
            evidence=sorted(
                {
                    (e.get("kind", ""), expression(e.get("detail", "")))
                    for e in row.get("evidence") or ()
                }
            ),
        )
    elif result["record"] == "symbol":
        result.update(
            container=bool(row.get("container")), signature=expression(row.get("signature", ""))
        )
    return result


def identity(event):
    """Pair before/after changes by exact logical row, never by shape."""
    if "record" not in event:
        return event["side"], event.get("field"), event.get("old_hash"), event.get("new_hash")
    row = event["record"]
    return (
        row.get("record_type"),
        row.get("id"),
        row.get("type"),
        row.get("from_id"),
        row.get("to_id"),
    )


def pairs(rows):
    by_id = defaultdict(dict)
    counts = Counter()
    for event in rows:
        side = event["side"]
        key = event["family"], identity(event)
        # Preserve repeated occurrences of the same record.
        number = counts[key, side]
        counts[key, side] += 1
        by_id[key, number][side] = event
    for ((family, _), _), pair in by_id.items():
        if "order" in pair or "diagnostic" in pair:
            (event,) = pair.values()
            field = event.get("field", "order")
            old, new = (event.get(s + "_hash", event[s]) for s in ("old", "new"))
            signature = {"kind": field}
            if field == "order":
                signature["records"] = event.get("order_records")
            elif field == "Exit":
                signature.update(old=old, new=new)
            else:
                signature.update(old=expression(old), new=expression(new))
        else:
            old, new = (pair.get(s, {}).get("record") for s in ("only_old", "only_new"))
            row = old or new
            signature = {
                "kind": row.get("type", row.get("record_type", "header")),
                "old": describe(old),
                "new": describe(new),
            }
            if old and new:
                signature["changed"] = sorted(
                    k
                    for k in old.keys() | new.keys()
                    if k not in old or k not in new or old[k] != new[k]
                )
        yield family, signature, old, new, list(pair.values())


def repo_events(folder):
    """Replay available exact delta files, including stages sharing one pair of streams."""
    report = json.loads((folder / "summary.json").read_text())
    for stage, result in (report["runs"] | report["cache_diffs"]).items():
        if result["identical"]:
            continue
        if stage in STAGES:
            a, b = ("off-" + STAGES[stage], "all-" + STAGES[stage])
        else:
            a, b = (stage + "-fresh", stage + "-replay")
        source = dict(id=report["id"], profile="full", stage=stage)
        if result["stderr_diff"]:
            left, right = [(folder / (name + ".stderr")).read_text() for name in (a, b)]
            if stage not in STAGES:
                right = right.replace("graph progress phase=cache-hit source=index\n", "", 1)
            yield dict(
                source, side="diagnostic", family="shared", field="Stderr", old=left, new=right
            )
        if "delta_file" not in result:
            require(
                result["stderr_diff"]
                and not any(result[k] for k in ("only_old", "only_new", "order_mismatches")),
                f"missing delta {report['id']} {stage}",
            )
            continue
        counts = Counter()
        path = folder / result["delta_file"]
        require(path.parent == folder, "invalid delta path")
        with path.open() as stream:
            for line in stream:
                delta = json.loads(line)
                counts[delta["side"]] += 1
                delta.setdefault("family", "shared")
                yield dict(source, delta_file=path.name, **delta)
        for side in ("only_old", "only_new", "order"):
            require(
                counts[side] == result["order_mismatches" if side == "order" else side],
                f"truncated delta {report['id']} {stage} {side}",
            )


def order_owners(stream, wanted):
    """Look up moved rows by exact one-based wire positions, including file owners."""
    owners = {}
    found = {}
    with stream:
        for index, line in enumerate(stream, 1):
            if line.startswith(b'{"record_type":"file",'):
                row = json.loads(line)
                owners[row["id"]] = LANG.get(row.get("language"))
            if index not in wanted:
                continue
            row = json.loads(line)
            origin = row.get("from_id", "")
            family = LANG.get(row.get("language")) or owners.get(origin)
            if not family:
                family = LANG.get(endpoint(origin)[0].split("/")[0])
            found[index] = (family, row.get("type", row.get("record_type", "header")))
            if len(found) == len(wanted):
                break
    require(found.keys() == wanted, "missing reordered record")
    return found


def routed(stream, *, fixture=None, repo=None):
    """Attach source context after computing exact keys, keeping their preimages intact."""
    cache = {}
    for stage, rows in groupby(stream, lambda r: r["stage"]):
        shared = []
        changed = set()
        for event in rows:
            if event["family"] == "shared":
                if "key" not in event:
                    event["key"] = fingerprint(event)
                shared.append(event)
            else:
                changed.add(event["family"])
                yield event
        orders = [e for e in shared if e["side"] == "order"]
        if orders:
            key = orders[0].get("delta_file", stage)
            if key not in cache:
                moved = {}
                for i, side in enumerate(("old", "new")):
                    if fixture is not None:
                        pair = (fixture["Runs"] | fixture["Cached"])[stage]["Difference"]
                        source = BytesIO(b64decode(pair[side.title()]["Output"], validate=True))
                    else:
                        names = Path(key).stem.split("-vs-")
                        source = (repo / (names[i] + ".ndjson")).open("rb")
                    moved[side] = order_owners(source, {e[side] for e in orders})
                cache[key] = moved
            for event in orders:
                event["order_records"] = [cache[key][side][event[side]] for side in ("old", "new")]
        for event in shared:
            if "order_records" in event:
                related = {f for f, _ in event["order_records"] if f}
            else:
                related = changed
            yield dict(event, affected_families=sorted(related))


def occurrences(stream):
    """Collapse identical records across replays, keeping each exact event key."""
    grouped = {}
    for (_, _, stage), rows in groupby(stream, lambda r: (r["id"], r["profile"], r["stage"])):
        for family, signature, old, new, batch in pairs(rows):
            source = batch[0]
            if stage not in STAGES:
                signature["cache"] = stage
            slug = re.sub("[^a-z0-9]+", "-", signature["kind"].lower()).strip("-")
            shape = f"{family}-{slug}-{fingerprint(signature)[:16]}"
            key = (source["id"], source["profile"], shape, fingerprint([old, new]))
            if key not in grouped:
                grouped[key] = signature, dict(
                    shape=shape,
                    family=family,
                    id=source["id"],
                    profile=source["profile"],
                    old=old,
                    new=new,
                    events=[],
                )
            item = grouped[key][1]
            for event in batch:
                if family == "shared":
                    item["affected_families"] = sorted(
                        set(item.get("affected_families", []))
                        | set(event.get("affected_families", []))
                    )
                position = {
                    k: v for k, v in event.items() if k not in ("id", "family", "profile", "record")
                }
                if "key" not in event:
                    position["key"] = fingerprint(event)
                item["events"].append(position)
    yield from grouped.values()


def inputs(directory, partial):
    for label in ("corpus", "probes"):
        root = directory / label
        if partial:
            entries = (e for p in sorted(root.glob("*.jsonl")) for e in spool(p))
        else:
            entries = fixture_rows(root)
        for entry in entries:
            yield routed(events(entry), fixture=entry)
    repos = sorted((directory / "repos").glob("*/summary.json"))
    require(partial or len(repos) == 91, "incomplete repo set")
    for path in repos:
        yield routed(repo_events(path.parent), repo=path.parent)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument(
        "--partial", action="store_true", help="preview incomplete inputs separately"
    )
    args = parser.parse_args()
    os.umask(0o077)
    output = args.directory / ("groups-partial" if args.partial else "groups")
    output.mkdir(exist_ok=True)
    index = {}
    # Truncate even families with no surviving differences on a rerun.
    with ExitStack() as stack:
        files = {
            f: stack.enter_context((output / (f + ".jsonl")).open("w"))
            for f in set(LANG.values()) | {"shared"}
        }
        for stream in inputs(args.directory, args.partial):
            for signature, row in occurrences(stream):
                shape = row["shape"]
                if shape not in index:
                    index[shape] = dict(
                        shape=shape,
                        signature=signature,
                        occurrences=0,
                        events=Counter(),
                        inputs=set(),
                    )
                item = index[shape]
                require(signature == item["signature"], "shape hash collision")
                item["occurrences"] += 1
                item["inputs"].add(row["id"])
                if "affected_families" in row:
                    item.setdefault("affected_families", set()).update(row["affected_families"])
                item["events"].update(e["side"] for e in row["events"])
                print(encoded(row), file=files[row["family"]])
    with (output / "index.jsonl").open("w") as out:
        for shape, item in sorted(index.items()):
            item["inputs"] = sorted(item["inputs"])
            if "affected_families" in item:
                item["affected_families"] = sorted(item["affected_families"])
            print(encoded(item), file=out)
    print(
        f"{len(index)} candidate groups, {sum(sum(v['events'].values()) for v in index.values())} events"
    )


if __name__ == "__main__":
    main()
