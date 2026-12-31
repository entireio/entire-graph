"""Check public replay evidence against the reviewed phase 1 decisions."""

import argparse
import json
from pathlib import Path
import re

from compare import ROOT, corpus, probes
from repos import require
from repos_report import LANG
from summary import PROFILES, events, fixture_rows

NOTES = ROOT / "rust/graph-core/src/next/notes"
KEY = re.compile("[0-9a-f]{64}")


def unique(items):
    obj = {}
    for name, value in items:
        require(name not in obj, f"duplicate JSON field: {name}")
        obj[name] = value
    return obj


def load_ledger(notes, inputs):
    text = (notes / "differences.md").read_text()
    labels = {}
    for label, verdict in re.findall(
        r"^### ([-a-z0-9_]+)\n\n\*\*([^*]+)\*\*", text, re.M
    ):
        require(label not in labels, f"duplicate decision: {label}")
        labels[label] = verdict

    cases = {}
    keys = set()
    for line in (notes / "differences.jsonl").read_text().splitlines():
        row = json.loads(line, object_pairs_hook=unique)
        case = row["id"], row["profile"]
        require(case not in cases, f"duplicate ledger entry: {case}")
        require(case[0] in inputs and case[1] in PROFILES, f"unknown case: {case}")
        expected = {}
        for label, hashes in row["decisions"].items():
            require(
                labels.get(label) == "New core right", f"unapproved decision: {label}"
            )
            require(isinstance(hashes, list) and hashes, f"empty decision: {label}")
            for key in hashes:
                require(
                    KEY.fullmatch(key) and key not in keys,
                    f"invalid or duplicate key: {key}",
                )
                expected[key] = label
                keys.add(key)
        require(expected, f"empty ledger entry: {case}")
        cases[case] = expected, row["selectors"]
    require(cases and keys, "empty ledger")
    return cases


def selector_keys(entry):
    # Mixed fixtures can differ from both reference streams. Pin the
    # directional deltas, never the entire header (which contains build IDs).
    result = {}
    for stage, routes in entry["Selectors"].items():
        selected = {}
        for route, outcome in routes.items():
            if isinstance(outcome, dict):
                pair = dict(entry, Runs={stage: outcome}, Cached={})
                keys = sorted(event["key"] for event in events(pair))
                require(keys, f"empty mixed selector: {route}")
                selected[route] = keys
            else:
                require(outcome in {"same", "unset", "all"}, f"bad selector: {outcome}")
                selected[route] = outcome
        result[stage] = selected
    return result


def check_profile(entry, routes, reviewed):
    name, profile = entry["ID"], entry["Profile"]
    prefix = f"{name} {profile}"
    require(
        not entry["Cached"],
        f"{prefix}: fresh and cache differ: {list(entry['Cached'])}",
    )
    expected, selectors = reviewed or ({}, None)
    actual = {}
    problems = []
    for event in events(entry):
        key = event["key"]
        label = expected.get(key)
        where = f"{event['stage']} {event['family']} {event['side']} {key}"
        require(key not in actual, f"{prefix}: duplicate {where}")
        if not label:
            problems.append(f"unexpected {where}")
        elif not label.startswith(event["family"] + "-"):
            problems.append(f"misattributed {where} to {label}")
        actual[key] = event
    for key in expected.keys() - actual.keys():
        problems.append(f"missing {expected[key]} {key}")

    observed = selector_keys(entry)
    stages = {"fresh", "edit_fresh"}
    require(set(observed) == stages, f"{prefix}: missing selector stage")
    if reviewed:
        require(set(selectors) == stages, f"{prefix}: stale selectors")
    for stage, outcomes in observed.items():
        require(
            set(outcomes) == routes, f"{prefix}: incomplete family selectors at {stage}"
        )
        if not reviewed:
            selectors = {stage: dict.fromkeys(routes, "same")}
        if outcomes != selectors.get(stage):
            problems.append(
                f"{stage} expected selectors {selectors.get(stage)}, got {outcomes}"
            )

    require(
        not problems,
        f"{prefix}: {len(problems)} differences\n" + "\n".join(problems[:12]),
    )
    return len(actual)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--shard", default="1/1")
    args = parser.parse_args()
    index, count = map(int, args.shard.split("/"))
    require(1 <= index <= count, "bad shard")
    inputs = [x["id"] for x in (*corpus(), *probes())]
    require(len(inputs) == len(set(inputs)), "duplicate public inputs")
    ledger = load_ledger(NOTES, set(inputs))
    selected = set(inputs[index - 1 :: count])
    routes = {}
    total = 0
    profiles = 0
    for entry in fixture_rows(args.directory):
        name = entry["ID"]
        require(name in selected, f"unexpected fixture: {name}")
        if entry["Profile"] == "full":
            routes[name] = {LANG[v] for v in entry["Languages"] or [] if v in LANG}
            if entry["Family"]:
                require(
                    entry["Family"] in routes[name], f"{name}: inactive probe family"
                )
        total += check_profile(
            entry, routes[name], ledger.get((name, entry["Profile"]))
        )
        profiles += 1
    require(selected and selected == set(routes), "incomplete replay selection")
    require(
        set.union(*routes.values()) == set(LANG.values()), "missing selector family"
    )
    print(
        f"{len(selected)} fixtures, {profiles} profiles, {total} reviewed differences, 0 unmatched"
    )


if __name__ == "__main__":
    main()
