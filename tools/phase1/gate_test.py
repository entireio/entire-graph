"""Small failure cases for the ledger, independent of any compiler or checkout."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, main

from gate import check_profile, load_ledger, selector_keys
from summary import events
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

    def test_no_selector_or_cache_escape(self):
        entry = sample()
        reviewed = review(entry)
        entry["Selectors"]["fresh"]["python"] = "unset"
        with self.assertRaisesRegex(ValueError, "selectors"):
            check_profile(entry, {"python"}, reviewed)
        entry["Cached"]["all-edit"] = entry["Runs"]["fresh"]
        with self.assertRaisesRegex(ValueError, "cache differ"):
            check_profile(entry, {"python"}, reviewed)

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
