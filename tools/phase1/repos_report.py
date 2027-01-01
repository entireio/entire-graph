"""Reduce repos.py output to JSON Lines. Keep deltas private beside raw streams."""

import argparse
import json
import os
from collections import Counter, defaultdict
from pathlib import Path
from statistics import median

from repos import digest, require, save

FAMILIES = Path(__file__).resolve().parents[2] / "internal/identity/families.txt"
LANG = {
    language: family
    for line in FAMILIES.read_text().splitlines()
    if "|" in line
    for family, languages in [line.split("|")]
    for language in languages.split(",")
}
STAGES = {
    "fresh": "base-fresh",
    "warm": "base-replay",
    "edit": "edit-replay",
    "edit_fresh": "edit-fresh",
}


def deltas(left, right, target):
    """Count exact NDJSON line multiplicities and check relative order independently.

    Retain raw streams for every differing pair. For a line appearing multiple
    times, pair its first occurrences in order and record any excess at the end.
    """
    counts = defaultdict(Counter)
    with left.open("rb") as stream:
        old = Counter(stream)
    with right.open("rb") as stream:
        new = Counter(stream)
    common = old & new
    del old, new

    def shared(path, side):
        remaining = common.copy()
        owners = {}
        with path.open("rb") as stream:
            for index, line in enumerate(stream, 1):
                # Owners are published before edges, even when unchanged.
                if line.startswith(
                    (b'{"record_type":"file",', b'{"record_type":"symbol",')
                ):
                    obj = json.loads(line)
                    owners[obj["id"]] = LANG.get(obj["language"], "shared")
                if remaining[line]:
                    remaining[line] -= 1
                    yield index, line
                    continue
                obj = json.loads(line)
                family = LANG.get(
                    obj.get("language"), owners.get(obj.get("from_id"), "shared")
                )
                counts[family][side] += 1
                report.write(
                    json.dumps(dict(side=side, family=family, index=index, record=obj))
                    + "\n"
                )

    moved = 0
    with target.open("w") as report:
        for (a, x), (b, y) in zip(
            shared(left, "only_old"), shared(right, "only_new"), strict=True
        ):
            if x != y:
                moved += 1
                report.write(json.dumps(dict(side="order", old=a, new=b)) + "\n")
    return dict(
        only_old=sum(c["only_old"] for c in counts.values()),
        only_new=sum(c["only_new"] for c in counts.values()),
        order_mismatches=moved,
        family_counts={
            k: dict(only_old=c["only_old"], only_new=c["only_new"])
            for k, c in counts.items()
        },
    )


def report(path, result):
    runs = result["runs"]
    label = result["id"][:3]
    require(result["status"] in ("match", "difference"), f"incomplete {label}")
    require(
        len(runs) >= 12 and all(r["code"] == 0 for r in runs.values()),
        f"failed CLI {label}",
    )
    available = set()
    pairs = {}
    differences = {}
    directory = path.parent

    def records(a, b):
        x, y = runs[a], runs[b]
        key = (x["sha256"], y["sha256"])
        if key in differences:
            return differences[key]
        match = key[0] == key[1]
        data = dict(
            identical=match,
            only_old=0,
            only_new=0,
            order_mismatches=0,
            family_counts={},
        )
        if not match:
            left = directory / (a + ".ndjson")
            right = directory / (b + ".ndjson")
            require((digest(left), digest(right)) == key, f"changed evidence {label}")
            data["delta_file"] = f"{a}-vs-{b}.jsonl"
            data.update(deltas(left, right, directory / data["delta_file"]))
            require(
                data["only_old"] - data["only_new"] == x["rows"] - y["rows"],
                "record totals",
            )
        differences[key] = data
        return data

    def pair(a, b):
        # Replay alone requests progress to prove the cache hit. Strip just
        # that exact control line when comparing a replay to a fresh run.
        left, right = [(directory / (name + ".stderr")).read_bytes() for name in (a, b)]
        if a.endswith("-fresh") and b.endswith("-replay"):
            right = right.replace(
                b"graph progress phase=cache-hit source=index\n", b"", 1
            )
        data = records(a, b).copy()
        data["stderr_diff"] = left != right
        data["identical"] &= left == right
        return data

    cache = {}
    reuse = {}
    for route in ("off", "all"):
        reuse[route] = runs[route + "-edit-index"].get("files_reused") or 0
        for stage in ("base", "edit"):
            prefix = f"{route}-{stage}-"
            require(
                runs[prefix + "replay"]["source_index"], f"unverified replay {label}"
            )
            cache[prefix.rstrip("-")] = pair(prefix + "fresh", prefix + "replay")
            for action in ("fresh", "replay"):
                available.update(
                    LANG[lang]
                    for lang in runs[prefix + action]["languages"]
                    if lang in LANG
                )
    for mode, stage in STAGES.items():
        pairs[mode] = pair("off-" + stage, "all-" + stage)
    return dict(
        id="repo/" + label,
        core=next(
            value
            for name, value in result["builds"].items()
            if Path(name).name == "standalone-graph"
        ),
        families=sorted(available),
        runs=pairs,
        cache_consistent=all(v["identical"] for v in cache.values()),
        cache_diffs={k: v for k, v in cache.items() if not v["identical"]},
        files_reused=reuse,
    )


def timings(results):
    out = {}
    for name, route in (("old", "off"), ("new", "all")):
        rows = []
        for result in results:
            cold, edit = [
                result["runs"][f"{route}-{stage}-index"] for stage in ("base", "edit")
            ]
            require(
                cold["code"] == edit["code"] == 0 and cold["rss"] and edit["rss"],
                "bad measurement",
            )
            rows.append(
                (
                    cold["wall_s"],
                    edit["wall_s"],
                    max(cold["rss"], edit["rss"]) / (1024**2),
                )
            )
        out[name] = dict(zip(("full_s", "edit_s", "peak_mib"), map(median, zip(*rows))))
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--partial", action="store_true", help="diagnostic only")
    args = parser.parse_args()
    os.umask(0o077)
    entries = {}
    for path in sorted(args.directory.glob("*/result.json")):
        result = json.loads(path.read_text())
        if args.partial and result["status"] == "running":
            continue
        require(result["status"] in ("match", "difference"), f"unfinished run {path}")
        label = result["id"][:3]
        require(
            label.isdigit() and label not in entries, "duplicate or invalid input ID"
        )
        entries[label] = (path, result)
    require(
        entries and (args.partial or len(entries) == 91),
        "expected all 91 complete inputs",
    )
    rows = [r for _, r in entries.values()]
    require(
        all(
            r["builds"] == rows[0]["builds"] and r["mode"] == rows[0]["mode"]
            for r in rows
        ),
        "mixed builds or modes",
    )
    for path, result in entries.values():
        row = report(path, result)
        save(path.with_name("summary.json"), row)
        print(json.dumps(row, sort_keys=True), flush=True)
    if rows[0]["mode"] == "final":
        save(
            args.directory / "medians.json",
            dict(
                inputs=len(rows),
                medians=timings(rows),
                peak_rss_bytes={
                    name: max(
                        r["runs"][f"{route}-{stage}-index"]["rss"]
                        for r in rows
                        for stage in ("base", "edit")
                    )
                    for name, route in (("old", "off"), ("new", "all"))
                },
                peak_definition="Per repository, maximum of base and edit index maximum resident set sizes from macOS time -l, in bytes. Concurrent process RSS values are not added.",
                jobs=rows[0].get("jobs", 1),
                workers=rows[0].get("workers", 4),
            ),
        )


if __name__ == "__main__":
    main()
