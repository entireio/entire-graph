"""Small failure cases for the ledger, independent of any compiler or checkout."""

import json
import os
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, main, mock

import compare

from gate import (
    REFERENCE_COMMIT,
    check_profile,
    check_repositories,
    load_ledger,
    replay_parts,
    repository_key,
    selector_keys,
)
from repos import environment
from summary import PROFILES, STAGES, events
from summary_test import stream


def sample(left="a", right="b", stderr=""):
    return {
        "ID": "cases/example",
        "Profile": "full",
        "Runs": {
            "fresh": {
                "Old": "a",
                "New": "b",
                "Difference": {
                    "Old": stream(left),
                    "New": stream(right, stderr=stderr),
                },
            }
        },
        "Cached": {},
        "Selectors": {"fresh": {"python": "all"}, "edit_fresh": {"python": "same"}},
    }


def review(entry):
    keys = {e["key"]: e["family"] + "-change" for e in events(entry)}
    return keys, selector_keys(entry)


class ReplayParts(TestCase):
    def test_relative_worker_is_resolved_in_the_callers_directory(self):
        with TemporaryDirectory() as directory:
            caller = Path(directory).resolve()
            worker = caller / "worker"
            worker.touch()
            (caller / "replay").touch()
            (caller / "standalone-graph").touch()
            previous = Path.cwd()
            try:
                os.chdir(caller)
                with mock.patch.object(sys, "argv", ["compare", "--reference", ".", "--worker", "worker", "--core", "worker",
                                                    "--output", "out", "--input", "corpus"]), \
                     mock.patch.object(compare, "corpus", return_value=[{"id": "one"}]), \
                     mock.patch.object(compare.subprocess, "Popen") as start, \
                     mock.patch.object(compare.subprocess, "run") as run:
                    child = start.return_value.__enter__.return_value
                    child.wait.return_value = 0
                    compare.main()
                start.assert_called_once()
                self.assertEqual(start.call_args.args[0], [caller / "replay", "--reference"])
                self.assertEqual(start.call_args.kwargs["env"]["ENTIRE_GRAPH_RUST_BINARY"],
                                 str(caller / "standalone-graph"))
                self.assertIs(start.call_args.kwargs["stdin"], start.call_args.kwargs["stdout"])
                run.assert_called_once()
                fd, = run.call_args.kwargs["pass_fds"]
                self.assertGreaterEqual(fd, 0)
                self.assertEqual(run.call_args.args[0], [worker, "--reference-fd", str(fd)])
                self.assertEqual(run.call_args.kwargs["env"]["ENTIRE_GRAPH_RUST_BINARY"], str(worker))
                child.wait.assert_called_once_with()
                self.assertTrue((caller / "out/complete").exists())
            finally:
                os.chdir(previous)

    def test_exact_partition_and_missing_or_stale_evidence(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            inputs = [str(i) for i in range(37)]
            core = "a" * 64
            for shard in range(4):
                selected = inputs[shard::4]
                for part in range(4):
                    folder = root / f"part-{part}"
                    folder.mkdir(exist_ok=True)
                    names = inputs[shard + 4 * part :: 16]
                    (folder / "inputs.json").write_text(json.dumps({"inputs": names, "core": core}))
                    (folder / "complete").touch()
                    with (folder / "rows.jsonl").open("w") as rows:
                        for name in names:
                            for profile in PROFILES:
                                print(json.dumps(dict(ID=name, Profile=profile, Edited=True,
                                                      Runs=dict.fromkeys(STAGES))), file=rows)
                entries = list(replay_parts(root, selected, core))
                self.assertCountEqual([r["ID"] for r in entries], selected * 3)
                with self.assertRaisesRegex(ValueError, "wrong companion"):
                    list(replay_parts(root, selected, "b" * 64))
                with self.assertRaisesRegex(ValueError, "wrong selection"):
                    list(replay_parts(root, selected[::-1], core))
                (folder / "complete").unlink()
                with self.assertRaisesRegex(ValueError, "uncompleted"):
                    list(replay_parts(root, selected, core))


class Ledger(TestCase):
    def test_added_missing_reversed_and_repeated_records(self):
        reviewed = review(sample())
        self.assertEqual(check_profile(sample(), {"python"}, reviewed), 2)
        for a, b in [("aa", "b"), ("a", "bb"), ("", "b"), ("a", ""), ("b", "a")]:
            with (
                self.subTest(a=a, b=b),
                self.assertRaisesRegex(ValueError, "differences"),
            ):
                check_profile(sample(a, b), {"python"}, reviewed)

    def test_changed_order_and_stderr(self):
        reviewed = review(sample("ab", "ba"))
        for entry in (sample("ba", "ab"), sample("ab", "ba", "new warning")):
            with self.assertRaisesRegex(ValueError, "unexpected"):
                check_profile(entry, {"python"}, reviewed)

    def test_explicit_replay_routes_preserve_legacy_reference_keys(self):
        with mock.patch.dict(os.environ, ENTIRE_GRAPH_NEXT="python"):
            for route in ("off", "all"):
                env = environment(Path("."), "companion", route)
                self.assertEqual(env["ENTIRE_GRAPH_NEXT"], route)

        entry = sample()
        entry["Selectors"]["fresh"]["python"] = "unset"
        keys, selectors = review(entry)
        self.assertEqual(selectors["fresh"]["python"], "unset")
        check_profile(entry, {"python"}, (keys, selectors))
        entry["Cached"]["unset-warm"] = entry["Runs"]["fresh"]
        with self.assertRaisesRegex(ValueError, "unset-warm.*ENTIRE_GRAPH_NEXT=off"):
            check_profile(entry, {"python"}, (keys, selectors))

    def test_no_selector_or_cache_escape(self):
        entry = sample()
        reviewed = review(entry)
        entry["Selectors"]["fresh"]["python"] = "unset"
        with self.assertRaisesRegex(ValueError, "selectors.*unset.*ENTIRE_GRAPH_NEXT=off"):
            check_profile(entry, {"python"}, reviewed)
        entry["Cached"]["all-edit"] = entry["Runs"]["fresh"]
        with self.assertRaisesRegex(ValueError, "cache differ"):
            check_profile(entry, {"python"}, reviewed)

    def test_independent_reference_keeps_reviewed_events(self):
        entry = sample()
        expected = review(entry)
        entry["Reference"] = REFERENCE_COMMIT
        with self.assertRaisesRegex(ValueError, "invalid reference"):
            check_profile(entry, {"python"}, expected)
        del entry["Selectors"]
        check_profile(entry, {"python"}, expected)
        entry["Reference"] = "candidate"
        with self.assertRaisesRegex(ValueError, "invalid reference"):
            check_profile(entry, {"python"}, expected)

    def test_stale_selectors(self):
        entry = sample()
        keys, selectors = review(entry)
        selectors["removed"] = {"python": "all"}
        with self.assertRaisesRegex(ValueError, "stale selectors"):
            check_profile(entry, {"python"}, (keys, selectors))

    def test_mixed_selector_changes(self):
        entry = sample()
        entry["Selectors"]["fresh"]["python"] = sample("x", "y")["Runs"]["fresh"]
        reviewed = review(entry)
        self.assertEqual(check_profile(entry, {"python"}, reviewed), 2)
        entry["Selectors"]["fresh"]["python"] = sample("x", "z")["Runs"]["fresh"]
        with self.assertRaisesRegex(ValueError, "selectors"):
            check_profile(entry, {"python"}, reviewed)

    def test_every_active_heading_needs_a_witness(self):
        with TemporaryDirectory() as root:
            notes = Path(root)
            entry = sample()
            keys, selectors = review(entry)
            label = "python-change"
            row = dict(
                id=entry["ID"],
                profile="full",
                decisions={label: list(keys)},
                selectors=selectors,
            )
            (notes / "differences.jsonl").write_text(json.dumps(row))
            (notes / "repository-witnesses.json").write_text("{}")
            doc = notes / "differences.md"
            text = "### python-change\n\n**New core right**\n\n### python-other\n\n"
            for verdict in ["**New core right**", "missing verdict"]:
                doc.write_text(text + verdict)
                with self.assertRaisesRegex(ValueError, "python-other"):
                    load_ledger(notes, {row["id"]})
            doc.write_text(text + "**Resolved**")
            cases, _ = load_ledger(notes, {row["id"]})
            self.assertEqual(
                check_profile(entry, {"python"}, cases[row["id"], "full"]), 2
            )

    def test_rejects_incorrect_verdicts_and_repository_bindings(self):
        with TemporaryDirectory() as root:
            notes = Path(root)
            row = dict(
                id="cases/example",
                profile="full",
                decisions={"python-change": ["a" * 64]},
                selectors={},
            )
            (notes / "differences.jsonl").write_text(json.dumps(row))
            public = "### python-change\n\n**New core right**\n\n"
            private = "python-other"
            order = "shared-order-python"
            new = "New core right"
            for label, verdict, witnesses, error in [
                (private, "Equivalent", {}, "incorrect order verdict"),
                (order, new, {}, "incorrect order verdict"),
                (order, "Equivalent", {order: "b" * 64}, "order needs a probe"),
                (
                    private,
                    new,
                    {"python-change": "b" * 64},
                    "unexpected repository decision",
                ),
                (private, new, {private: "a" * 64}, "invalid or duplicate key"),
            ]:
                with self.subTest(label=label, verdict=verdict, witnesses=witnesses):
                    (notes / "differences.md").write_text(
                        public + f"### {label}\n\n**{verdict}**"
                    )
                    (notes / "repository-witnesses.json").write_text(
                        json.dumps(witnesses)
                    )
                    with self.assertRaisesRegex(ValueError, error):
                        load_ledger(notes, {row["id"]})

    def test_equivalent_requires_order_events(self):
        entry = sample("ab", "ba")
        keys, selectors = review(entry)
        approved = dict.fromkeys(keys, "shared-order-python")
        self.assertEqual(check_profile(entry, {"python"}, (approved, selectors)), 2)
        diagnostic = sample("ab", "ba", "warning")
        keys, selectors = review(diagnostic)
        with self.assertRaisesRegex(ValueError, "incorrect order attribution"):
            check_profile(
                diagnostic,
                {"python"},
                (dict.fromkeys(keys, "shared-order-python"), selectors),
            )

    def test_repository_witness_must_still_occur(self):
        with TemporaryDirectory() as root:
            folder = Path(root) / "001"
            folder.mkdir()
            delta = dict(side="only_new", family="python", index=1, record={"id": "x"})
            result = dict(
                identical=False,
                stderr_diff=False,
                only_new=1,
                only_old=0,
                order_mismatches=0,
                delta_file="delta.jsonl",
            )
            report = dict(
                core="build",
                id="repo/001",
                cache_consistent=True,
                cache_diffs={},
                runs={"fresh": result},
            )
            (folder / "summary.json").write_text(json.dumps(report))
            event = dict(delta, id=report["id"], profile="full", stage="fresh")
            witnesses = {"python-change": repository_key(event)}
            path = folder / result["delta_file"]
            path.write_text(json.dumps(delta))
            check_repositories(folder.parent, "build", witnesses)
            with self.assertRaisesRegex(ValueError, "different companion"):
                check_repositories(folder.parent, "other", witnesses)
            with self.assertRaisesRegex(ValueError, "misattributed go-change"):
                check_repositories(
                    folder.parent, "build", {"go-change": repository_key(event)}
                )
            for mismatch in [
                dict(cache_consistent=False),
                dict(cache_diffs={"edit": {}}),
            ]:
                with self.subTest(mismatch=mismatch):
                    (folder / "summary.json").write_text(json.dumps(report | mismatch))
                    with self.assertRaisesRegex(ValueError, "cache mismatch"):
                        check_repositories(folder.parent, "build", witnesses)
            (folder / "summary.json").write_text(json.dumps(report))
            path.write_text(json.dumps(dict(delta, record={"id": "y"})))
            with self.assertRaisesRegex(ValueError, "python-change"):
                check_repositories(folder.parent, "build", witnesses)

    def test_unapproved_or_duplicate_decision(self):
        with TemporaryDirectory() as root:
            notes = Path(root)
            label = "python-change"
            row = dict(
                id="cases/example",
                profile="full",
                decisions={label: ["a" * 64]},
                selectors={},
            )
            ledger = notes / "differences.jsonl"
            ledger.write_text(json.dumps(row))
            doc = notes / "differences.md"
            doc.write_text("### python-change\n\n**Old engine right**")
            with self.assertRaisesRegex(ValueError, "unapproved"):
                load_ledger(notes, {row["id"]})
            doc.write_text("### python-change\n\n**New core right**")
            ledger.write_text((json.dumps(row) + "\n") * 2)
            with self.assertRaisesRegex(ValueError, "duplicate"):
                load_ledger(notes, {row["id"]})


if __name__ == "__main__":
    main()
