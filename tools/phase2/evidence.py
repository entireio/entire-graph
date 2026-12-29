"""Assemble language evidence without approving discrepancies or switching routes."""
import argparse
import json
from pathlib import Path
import statistics

ROOT = Path(__file__).resolve().parents[2]
PROFILES = ("full", "fast", "syntax-only")


def records(folder, name):
    with (folder / f"{name}.ndjson").open() as stream:
        for line in stream:
            yield json.loads(line)


def unique(rows):
    result = {}
    for row in rows:
        key = row["language"]
        if key in result:
            raise ValueError(f"duplicate {key}")
        result[key] = row
    return result


def measure(rows, family, step, key):
    def median(route):
        return statistics.median(x[step][route][key] for x in rows)
    return round(100 * (median(family) / median("off") - 1), 2)


def reference_results(folder, languages):
    sources = ("oracles", "compiled", "dotnet", "data", "templates", "native", "rattle")
    baseline = {s: unique(records(folder, s)) for s in sources}
    rows = unique(r for suite in baseline.values() for r in suite.values())
    if rows.keys() != languages:
        raise ValueError(f"reference coverage mismatch {rows.keys() ^ languages}")
    grouped = {k: [r] for k, r in rows.items()}
    bindings = {"C++", "Swift", "Go", "Rust", "TypeScript", "Java", "Kotlin", "C#"}
    for suite, expected in (("calls", baseline["compiled"].keys()), ("bindings", bindings),
                            ("matlab", {"MATLAB"}), ("xaml", {"XAML"})):
        extra = unique(records(folder, suite))
        if extra.keys() != expected:
            raise ValueError(f"{suite} coverage mismatch {extra.keys() ^ expected}")
        for language, row in extra.items():
            grouped[language].append(row)
    return grouped


def valid_digest(value):
    return isinstance(value, str) and len(value) == 64 and all(c in "0123456789abcdef" for c in value)


def valid_stages(trace):
    """Require the actual stage observations even when the producer reports a match."""
    stages = {"file-input", "decoded", "endpoints", "profile", "dedup", "external",
              "warnings", "failures", "summary", "ordered", "public"}
    runs = trace["phases"]
    if set(runs) != {"old", "repeat", "next"} or set(runs["old"]) != stages:
        return False
    original = runs["old"]
    return (trace["stable"] and trace["matched"] and not trace["changed"]
            and original == runs["repeat"] == runs["next"]
            and all(n >= 0 and valid_digest(digest) for n, digest in original.values())
            and original["ordered"][0] == sum(original[k][0] for k in stages - {"ordered", "public"})
            and all(original[k][0] > 0 for k in ("file-input", "summary", "public")))


def assess(language, family, suites):
    details = []
    differences = []
    tier = None
    for row in suites:
        checks = row["checks"]
        if not checks or row["status"] not in ("pass", "difference", "partial"):
            raise ValueError(f"missing reference for {language}")
        for check in checks:
            hashes = check["sha256"]
            if not check["tree"] or not all(valid_digest(hashes[k]) for k in ("old", "repeat", "next")):
                raise ValueError(f"incomplete reference for {language}")
            for key in ("old", "next"):
                if check[key + "_correct"] is not (check[key] == check["expected"]):
                    raise ValueError(f"inconsistent {key} projection for {language}")
            if hashes["old"] != hashes["repeat"]:
                raise ValueError(f"unstable old reference for {language}")
            if (hashes["old"] == hashes["next"]) != check["ordered_match"]:
                raise ValueError(f"inconsistent snapshot hashes for {language}")
            if not check["ordered_match"]:
                differences.append(dict(reference=row["reference"], **check))
        tier = row.get("tier", tier)
        details.append(dict(reference=row["reference"], status=row["status"],
                            checks=len(checks), proxy=bool(row.get("proxy")),
                            observations=sum(len(c["expected"]) for c in checks),
                            relations=sorted({c.get("kind") or c["relation"] for c in checks}),
                            matched=all(c["next_correct"] for c in checks)))
    return dict(language=language, family=family, references=details,
                reference_match=all(d["matched"] for d in details),
                proxy_only=all(d["proxy"] for d in details), tier=tier,
                differences=differences)


def valid_updates(row):
    steps = row.get("steps", {})
    expected = {"original", "edit", "revert", "unseen"}
    if row["profile"] == "full":
        expected.add("body")
    if set(steps) != expected or row["route"] != "family":
        return False
    if steps["original"]["tree"] != steps["revert"]["tree"]:
        return False
    if len({s["tree"] for s in steps.values()}) != len(steps) - 1:
        return False
    # An update that recomputed the whole graph can still match fresh output.
    unchanged = 2 if row["profile"] == "full" else 1
    for name in ("edit", "unseen"):
        if steps[name]["files_reused"] != unchanged or len(steps[name]["misses"]) != 1:
            return False
    if "body" in steps:
        body = steps["body"]
        if (body["files_reused"] != unchanged or body["resolution_hits"] != unchanged
                or body["files_resolved"] != 1 or body["resolution_fallback"]
                or body["misses"] != [body["changed"]]):
            return False
    return all(s["tree"] and s["rows"] > 0 and valid_digest(s["sha256"]) and
               (name == "revert" or not s["index_cache_hit"])
               for name, s in steps.items())


def summarize(folder):
    registry = {}
    for line in (ROOT / "internal/identity/families.txt").read_text().splitlines():
        family, names = line.split("|")
        for language in names.split(","):
            registry[language] = family
    references = reference_results(folder, registry.keys())
    stages = {p: unique(records(folder, f"stages-{p}")) for p in PROFILES}
    updates = {p: unique(records(folder, f"matrix-{p}")) for p in PROFILES}
    timing = {k: [] for k in registry}
    for trial in records(folder, "paired"):
        timing[trial["language"]].append(trial)
    for series in [references, *stages.values(), *updates.values()]:
        if series.keys() != registry.keys():
            raise ValueError(f"coverage mismatch {series.keys() ^ registry.keys()}")
    for language, family in registry.items():
        evidence = assess(language, family, references[language])
        evidence["stages"] = all(valid_stages(stages[p][language]) for p in PROFILES)
        raw = stages["full"][language]["provider"]
        evidence["provider"] = bool(raw and raw["family"] == family and raw["route_verified"]
                                    and raw["stable"] and raw["agree"]
                                    and raw["classified_files"].get(language, 0) > 0)
        for profile in PROFILES:
            trace = stages[profile][language]
            update = updates[profile][language]
            if (trace["family"], trace["profile"], update["family"], update["profile"]) != (
                    family, profile, family, profile):
                raise ValueError(f"wrong family or profile for {language}")
        evidence["ordered_updates"] = all(valid_updates(updates[p][language]) for p in PROFILES)
        pairs = timing[language]
        trials = {x["trial"] for x in pairs}
        if (trials != set(range(len(pairs))) or len(pairs) < 2 or
                {tuple(x["order"]) for x in pairs} != {("off", family), (family, "off")}):
            raise ValueError(f"incomplete timings for {language}")
        for trial in pairs:
            if (trial["family"] != family or trial["base"]["off"]["tree"] == trial["edit"]["off"]["tree"]
                    or any(trial[k][family]["tree"] != trial[k]["off"]["tree"]
                           for k in ("base", "edit"))):
                raise ValueError(f"mismatched timing inputs for {language}")
        evidence["paired_replays"] = all(x["edit"][family]["replay_hit"] and
                                          x["edit"][family]["update_equal"] for x in pairs)
        evidence["old_replays"] = all(x["edit"]["off"]["replay_hit"] and
                                       x["edit"]["off"]["update_equal"] for x in pairs)
        evidence["trials"] = len(pairs)
        evidence["fixture_changes_pct"] = {
            "cold_ms": measure(pairs, family, "base", "ms"),
            "cold_rss": measure(pairs, family, "base", "rss_bytes"),
            "edit_ms": measure(pairs, family, "edit", "ms"),
            "edit_rss": measure(pairs, family, "edit", "rss_bytes"),
        }
        yield evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    complete = True
    for row in summarize(args.folder):
        print(json.dumps(row))
        complete &= all(row[k] for k in ("reference_match", "provider", "stages", "ordered_updates", "paired_replays"))
    return 0 if complete else 1


if __name__ == "__main__":
    raise SystemExit(main())
