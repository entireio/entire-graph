"""Check replay evidence against the reviewed phase 1 decisions."""

import argparse
import json
from pathlib import Path
import re

from compare import ROOT, corpus, probes
from repos import require
from repos_report import LANG
from shapes import fingerprint, repo_events
from summary import PROFILES, REFERENCE, events, fixture_rows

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
    for section in re.split(r"^### ", text, flags=re.M)[1:]:
        match = re.match(r"([-a-z0-9_]+)\n\n\*\*([^*]+)\*\*", section)
        require(match, f"invalid decision: {section[:80]}")
        label, verdict = match.groups()
        require(label not in labels, f"duplicate decision: {label}")
        require(
            verdict in {"New core right", "Equivalent", "Resolved"},
            f"unapproved decision: {label}",
        )
        if verdict != "Resolved":
            require(
                (verdict == "Equivalent") == label.startswith("shared-order-"),
                f"incorrect order verdict: {label}",
            )
        labels[label] = verdict

    active = {name for name, verdict in labels.items() if verdict != "Resolved"}
    public = set()
    cases = {}
    keys = set()
    for line in (notes / "differences.jsonl").read_text().splitlines():
        row = json.loads(line, object_pairs_hook=unique)
        case = row["id"], row["profile"]
        require(case not in cases, f"duplicate ledger entry: {case}")
        require(case[0] in inputs and case[1] in PROFILES, f"unknown case: {case}")
        expected = {}
        for label, hashes in row["decisions"].items():
            require(label in active, f"unapproved decision: {label}")
            public.add(label)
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
    witnesses = json.loads(
        (notes / "repository-witnesses.json").read_text(), object_pairs_hook=unique
    )
    private = active - public
    for label, key in witnesses.items():
        require(label in private, f"unexpected repository decision: {label}")
        require(not label.startswith("shared-order-"), f"order needs a probe: {label}")
        require(
            KEY.fullmatch(key) and key not in keys, f"invalid or duplicate key: {key}"
        )
        keys.add(key)
    missing = private - witnesses.keys()
    require(not missing, f"decisions without differences: {sorted(missing)}")
    return cases, witnesses


def repository_key(event):
    # Keep the record, source, stage and direction. Inserting an unrelated
    # record earlier in the stream must not invalidate the witness.
    return fingerprint(
        {k: v for k, v in event.items() if k not in {"index", "delta_file"}}
    )


def check_repositories(directory, core, witnesses):
    remaining = {key: label for label, key in witnesses.items()}
    for path in sorted(directory.glob("*/summary.json")):
        report = json.loads(path.read_text())
        require(report["core"] == core, f"different companion: {path}")
        require(
            report["cache_consistent"] and not report["cache_diffs"],
            f"cache mismatch: {path}",
        )
        for event in repo_events(path.parent):
            if event["stage"] == "fresh" and event["side"] != "order":
                label = remaining.pop(repository_key(event), None)
                if label:
                    require(
                        label.startswith(event["family"] + "-"),
                        f"misattributed {label}",
                    )
    require(
        not remaining, f"missing repository differences: {sorted(remaining.values())}"
    )


REFERENCE_COMMIT = "e21ebc2a567b5bdbf66ff766fa90372972312d44"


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
        f"{prefix}: fresh and cache differ: {list(entry['Cached'])}. {REFERENCE}",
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
        elif label.startswith("shared-order-") != (event["side"] == "order"):
            problems.append(f"incorrect order attribution of {where} to {label}")
        actual[key] = event
    for key in expected.keys() - actual.keys():
        problems.append(f"missing {expected[key]} {key}")

    # Historical spools include selector outcomes. Current CI compares
    # independent executables directly and still checks every reviewed key.
    if "Reference" in entry:
        require(entry["Reference"] == REFERENCE_COMMIT and "Selectors" not in entry,
                f"{prefix}: invalid reference")
    else:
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
                    f"{stage} expected selectors {selectors.get(stage)}, got {outcomes}. {REFERENCE}"
                )

    require(
        not problems,
        f"{prefix}: {len(problems)} differences\n" + "\n".join(problems[:12]),
    )
    return len(actual)


def replay_parts(directory, selected, core):
    """Reassemble one original shard from four disjoint worker selections."""
    for part in range(4):
        folder = directory / f"part-{part}"
        manifest = json.loads((folder / "inputs.json").read_text())
        require(manifest["core"] == core, f"wrong companion in {folder}")
        require(manifest["inputs"] == selected[part::4], f"wrong selection in {folder}")
        yield from fixture_rows(folder)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--shard", default="1/1")
    parser.add_argument("--parts-core", help="verify four public replay parts against this companion digest")
    scope = parser.add_mutually_exclusive_group(required=True)
    scope.add_argument(
        "--repos", type=Path, help="directory of pinned repository reports"
    )
    scope.add_argument(
        "--public-only", action="store_true", help="skip private replays"
    )
    args = parser.parse_args()
    index, count = map(int, args.shard.split("/"))
    require(1 <= index <= count, "bad shard")
    inputs = [x["id"] for x in (*corpus(), *probes())]
    require(len(inputs) == len(set(inputs)), "duplicate public inputs")
    ledger, witnesses = load_ledger(NOTES, set(inputs))
    if args.repos:
        core = json.loads((args.directory / "inputs.json").read_text())["core"]
        check_repositories(args.repos, core, witnesses)
        print(f"{len(witnesses)} repository decisions verified")
    else:
        print(f"Public replay only, {len(witnesses)} repository decisions not replayed")
    selection = inputs[index - 1 :: count]
    selected = set(selection)
    rows = fixture_rows(args.directory)
    if args.parts_core is not None:
        require(args.public_only and KEY.fullmatch(args.parts_core), "bad public replay digest")
        rows = replay_parts(args.directory, selection, args.parts_core)
    routes = {}
    total = 0
    profiles = 0
    for entry in rows:
        require(entry.get("Reference") == REFERENCE_COMMIT, "wrong baseline")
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
        set.union(*routes.values()) == set(LANG.values()), "missing language family"
    )
    print(
        f"{len(selected)} fixtures, {profiles} profiles, {total} reviewed differences, 0 unmatched"
    )


if __name__ == "__main__":
    main()
