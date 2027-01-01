"""Turn private replay spools into directional deltas and the phase 1 table."""

import argparse
from base64 import b64decode
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from compare import corpus, probes
from repos import require
from repos_report import LANG, STAGES, deltas

PROFILES = {"syntax-only", "fast", "full"}
FAMILIES = set(LANG.values())
REFERENCE = "The legacy label `unset` denotes the reference run with `ENTIRE_GRAPH_NEXT=off`."


def differences(observation):
    """All unmatched line occurrences, common-row permutations and diagnostics."""
    if observation["Old"] == observation["New"]:
        require("Difference" not in observation, "unexpected evidence at equality")
        return
    pair = observation["Difference"]
    left, right = pair["Old"], pair["New"]
    for field in ("Exit", "Stderr", "Error"):
        if left[field] != right[field]:
            yield dict(
                side="diagnostic",
                family="shared",
                field=field,
                old=left[field],
                new=right[field],
            )
    with TemporaryDirectory() as folder:
        a, b, target = [Path(folder) / name for name in ("old", "new", "delta")]
        a.write_bytes(b64decode(left["Output"] or "", validate=True))
        b.write_bytes(b64decode(right["Output"] or "", validate=True))
        deltas(a, b, target)
        old_lines = a.read_bytes().splitlines(True)
        new_lines = b.read_bytes().splitlines(True)
        with target.open() as stream:
            for raw in stream:
                item = json.loads(raw)
                if item["side"] == "order":
                    item.update(
                        family="shared",
                        old_hash=hashlib.sha256(old_lines[item["old"] - 1]).hexdigest(),
                        new_hash=hashlib.sha256(new_lines[item["new"] - 1]).hexdigest(),
                    )
                else:
                    lines = old_lines if item["side"] == "only_old" else new_lines
                    item["wire_hash"] = hashlib.sha256(
                        lines[item["index"] - 1]
                    ).hexdigest()
                yield item


def spool(path):
    with path.open("rb") as stream:
        for line in stream:
            if not line.endswith(b"\n"):
                # A live worker may still be writing. Final validation checks
                # that every expected (input, profile) exists exactly once.
                break
            yield json.loads(line)


def events(entry):
    for group in ("Runs", "Cached"):
        for stage, pair in entry[group].items():
            different = False
            for delta in differences(pair):
                different = True
                delta.update(id=entry["ID"], profile=entry["Profile"], stage=stage)
                encoded = json.dumps(
                    delta, sort_keys=True, separators=(",", ":")
                ).encode()
                yield dict(delta, key=hashlib.sha256(encoded).hexdigest())
            require(
                different == (pair["Old"] != pair["New"]), "unaccounted byte mismatch"
            )


def fixture_differences(path):
    for entry in spool(path):
        yield from events(entry)


def fixture_rows(directory):
    manifest = json.loads((directory / "inputs.json").read_text())
    require((directory / "complete").exists(), f"uncompleted workers in {directory}")
    expected = set(manifest["inputs"])
    require(
        expected and len(expected) == len(manifest["inputs"]),
        "empty or duplicate selection",
    )
    seen = defaultdict(set)
    for path in sorted(directory.glob("*.jsonl")):
        for entry in spool(path):
            name, profile = entry["ID"], entry["Profile"]
            require(
                profile in PROFILES and profile not in seen[name],
                f"duplicate profile {name}/{profile}",
            )
            seen[name].add(profile)
            require(
                entry["Edited"] and set(entry["Runs"]) == set(STAGES),
                f"missing replay: {name}",
            )
            yield entry
    require(
        set(seen) == expected and all(p == PROFILES for p in seen.values()),
        "incomplete fixture replay",
    )


class Comparison:
    def __init__(self):
        self.by_family = defaultdict(set)
        self.totals = defaultdict(Counter)
        self.changed = set()
        self.record_deltas = defaultdict(set)
        self.coverage = Counter()
        self.streams = Counter()
        self.inputs = defaultdict(set)
        self.matches = Counter()
        self.canary = False

    def register(self, name, families):
        group = name.partition("/")[0]
        self.inputs[group].add(name)
        for family in families or ["shared"]:
            self.by_family[family].add(name)

    def add(self, name, family, side, count=1):
        if count:
            self.changed.add(name)
            self.by_family[family].add(name)
            self.totals[family][side] += count
            if side in ("only_old", "only_new"):
                self.record_deltas[family].add(name)

    def fixture(self, entry):
        name = entry["ID"]
        families = {LANG[lang] for lang in entry["Languages"] or () if lang in LANG}
        if entry["Family"]:
            require(
                entry["Family"] in families,
                f"missing expected family {entry['Family']} in {name}: {families}",
            )
        self.register(name, families)
        for stage, obs in entry["Runs"].items():
            self.streams[stage] += 1
            self.matches[stage] += obs["Old"] == obs["New"]
        self.coverage["cache"] += len(entry["Cached"])
        for delta in events(entry):
            self.add(name, delta["family"], delta["side"])
            if delta.get("field") == "Exit":
                self.coverage["exit"] += 1
            r = delta.get("record", {})
            if (
                name == "probe/javascript/three-level"
                and delta["stage"] == "fresh"
                and delta["profile"] == "full"
                and delta["side"] == "only_old"
                and r.get("type") == "CALLS"
                and r["from_id"].endswith(":outer")
                and r["to_id"].endswith(":inner")
                and r["resolution"] == "exact"
                and r["confidence"] == 0.92
            ):
                self.canary = True

    def repo(self, entry):
        name = entry["id"]
        require(
            name.startswith("repo/") and name not in self.inputs["repo"],
            "unexpected repository",
        )
        self.register(name, entry["families"])
        require(set(entry["runs"]) == set(STAGES), f"missing repository stages: {name}")
        self.coverage["cache"] += len(entry["cache_diffs"])
        for stage, obs in (entry["runs"] | entry["cache_diffs"]).items():
            if stage in STAGES:
                self.streams[stage] += 1
                self.matches[stage] += obs["identical"]
            if not obs["identical"]:
                self.changed.add(name)
            for side in ("only_old", "only_new"):
                require(
                    sum(v[side] for v in obs["family_counts"].values()) == obs[side],
                    f"bad attribution {name}",
                )
                for family, counts in obs["family_counts"].items():
                    self.add(name, family, side, counts[side])
            self.add(name, "shared", "order", obs["order_mismatches"])
            self.add(name, "shared", "diagnostic", int(obs["stderr_diff"]))

    def markdown(self, core, source):
        require(
            self.canary, "missing JavaScript three-level CALLS exact 0.92 difference"
        )
        require(
            self.inputs["repo"] and len(self.inputs["repo"]) == 91,
            "incomplete repository cohort",
        )
        fixtures = set.union(
            *(ids for group, ids in self.inputs.items() if group != "repo")
        )
        expected = {i["id"] for i in corpus()} | {i["id"] for i in probes()}
        require(fixtures == expected, "fixture selection changed")
        require(
            len(FAMILIES) == 32 and set(self.by_family) <= FAMILIES | {"shared"},
            "bad family selection",
        )
        require(
            all(
                sum(i.startswith("probe/" + f + "/") for i in fixtures) >= 40
                for f in FAMILIES
            ),
            "probe gap",
        )
        expected_streams = len(fixtures) * len(PROFILES) + len(self.inputs["repo"])
        require(
            self.streams == Counter({stage: expected_streams for stage in STAGES}),
            "incomplete stage coverage",
        )
        total = len(fixtures) + len(self.inputs["repo"])
        yield "# Phase 1 ordered comparison"
        yield ""
        yield f"Both routes ran Rust build `{source}` with companion SHA-256"
        yield f"`{core}`. {REFERENCE}"
        yield "The candidate ran with `ENTIRE_GRAPH_NEXT=all`."
        yield ""
        yield f"Of {total:,} distinct inputs, {total-len(self.changed):,} matched throughout."
        yield f"The {len(fixtures)-len(self.inputs['probe']):,} corpus and language-matrix cases and"
        yield f"{len(self.inputs['probe']):,} generated probes ran in syntax-only, fast and full."
        yield "The 91 pinned repositories ran in full."
        yield ""
        yield "| Input set | Distinct inputs | Identical | Different |"
        yield "|---|---:|---:|---:|"
        for label, ids in (
            ("Corpus and matrix", fixtures - self.inputs["probe"]),
            ("Generated probes", self.inputs["probe"]),
            ("Pinned repositories", self.inputs["repo"]),
        ):
            yield f"| {label} | {len(ids):,} | {len(ids-self.changed):,} | {len(ids&self.changed):,} |"
        yield ""
        yield "Mixed inputs count once in each family present. Whole input identical"
        yield "requires byte agreement in every profile and stage, including order,"
        yield "diagnostics and exit status. Family records equal compares the multiset"
        yield "of records attributed to the family, so a change elsewhere in a mixed"
        yield "input does not penalize it. Each old-only or new-only occurrence counts"
        yield "once per profile and stage. A changed record counts on both sides."
        yield "File and symbol language, then relation source, determine attribution."
        yield "Shared covers summaries, diagnostics, refusals and unattributed rows."
        yield "Its input count includes inputs with shared differences or no family."
        yield ""
        yield "| Family | Inputs run | Whole input identical | Family records equal | Old only | New only |"
        yield "|---|---:|---:|---:|---:|---:|"
        for f in sorted(FAMILIES) + ["shared"]:
            ids = self.by_family[f]
            counts = self.totals[f]
            yield f"| {f} | {len(ids):,} | {len(ids-self.changed):,} | {len(ids-self.record_deltas[f]):,} | {counts['only_old']:,} | {counts['only_new']:,} |"
        all_counts = sum(self.totals.values(), Counter())
        different_records = set().union(*self.record_deltas.values())
        yield f"| **All distinct inputs** | {total:,} | {total-len(self.changed):,} | {total-len(different_records):,} | {all_counts['only_old']:,} | {all_counts['only_new']:,} |"
        yield ""
        yield "| Comparison | Ordered streams | Identical |"
        yield "|---|---:|---:|"
        for stage, title in zip(
            STAGES,
            (
                "Fresh",
                "Reused index",
                "One-file edit, incremental",
                "Edited tree, fresh",
            ),
            strict=True,
        ):
            yield f"| {title} | {self.streams[stage]:,} | {self.matches[stage]:,} |"
        yield f"| **All comparisons** | {sum(self.streams.values()):,} | {sum(self.matches.values()):,} |"
        yield ""
        yield "Both engines also replayed cached output against their own fresh"
        yield f"output. {self.coverage['cache']:,} of {2*self.streams['warm']+2*self.streams['edit']:,} such checks differed."
        yield "Invalid ignore policies refuse indexing before replay. Their repeated"
        yield "checks compare refusal diagnostics and exit codes."
        yield f"Common rows out of order numbered {self.totals['shared']['order']:,}."
        yield f"The diagnostic channels differed {self.totals['shared']['diagnostic']-self.coverage['exit']:,} times and exit status differed {self.coverage['exit']:,} times."
        yield ""
        yield "The JavaScript three-level probe exposed the old-only outer to inner"
        yield "call at exact resolution and 0.92 confidence."
        yield ""
        yield "Reproduction uses [the fixture runner](../../../../../tools/phase1/compare.py)"
        yield "and [the repository comparison](../../../../../tools/phase1/repos.py)."


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--source",
        required=True,
        help="Engine source revision used by the pinned executable",
    )
    parser.add_argument(
        "--repos", type=Path, required=True, help="JSONL from repos_report.py"
    )
    parser.add_argument(
        "fixtures", type=Path, nargs="+", help="One or more complete compare.py outputs"
    )
    args = parser.parse_args()
    report = Comparison()
    core = None
    seen = set()
    for folder in args.fixtures:
        manifest = json.loads((folder / "inputs.json").read_text())
        core = core or manifest["core"]
        require(core == manifest["core"], "mixed companion builds")
        require(not seen.intersection(manifest["inputs"]), "overlapping shards")
        seen.update(manifest["inputs"])
        for row in fixture_rows(folder):
            report.fixture(row)
    for row in spool(args.repos):
        require(core == row["core"], "different repository companion")
        report.repo(row)
    print("\n".join(report.markdown(core, args.source)))


if __name__ == "__main__":
    main()
