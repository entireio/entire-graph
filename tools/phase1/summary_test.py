"""Small, compiler-free checks for the directional evidence format."""

from base64 import b64encode
import json
from unittest import TestCase, main

from summary import Comparison, events


def stream(labels, *, exit_code=0, stderr=""):
    records = [
        json.dumps(dict(record_type="file", id=name, language="Python")) + "\n"
        for name in labels
    ]
    return dict(
        Exit=exit_code,
        Stderr=stderr,
        Error="",
        Output=b64encode("".join(records).encode()).decode(),
    )


def changes(a, b):
    entry = {
        "ID": "probe/python/test",
        "Profile": "full",
        "Runs": {
            "fresh": {
                "Old": "a",
                "New": "b",
                "Difference": {"Old": a, "New": b},
            }
        },
        "Cached": {},
    }
    return list(events(entry))


class DirectionalComparison(TestCase):
    def test_counts_occurrences(self):
        rows = changes(stream("xaabb"), stream("xabc"))
        self.assertCountEqual(
            [(r["side"], r["record"]["id"]) for r in rows],
            [("only_old", "a"), ("only_old", "b"), ("only_new", "c")],
        )
        self.assertTrue(all(r["family"] == "python" for r in rows))
        self.assertEqual(len({r["key"] for r in rows}), 3)

    def test_direction_and_order_are_in_the_key(self):
        a, b = stream("xy"), stream("yx")
        forward = changes(a, b)
        self.assertEqual([r["side"] for r in forward], ["order", "order"])
        self.assertTrue(
            {r["key"] for r in forward}.isdisjoint(r["key"] for r in changes(b, a))
        )

    def test_diagnostic_only_change(self):
        rows = changes(stream("", exit_code=1, stderr="policy"), stream(""))
        self.assertEqual({r["field"] for r in rows}, {"Exit", "Stderr"})

    def test_mixed_input_is_identical_only_in_unaffected_family(self):
        report = Comparison()
        name = "repo/001"
        report.register(name, {"dart", "yaml"})
        report.add(name, "yaml", "only_old")
        report.add(name, "shared", "order")
        self.assertIn(name, report.changed)
        self.assertIn(name, report.record_deltas["yaml"])
        self.assertNotIn(name, report.record_deltas["dart"])
        self.assertNotIn(name, report.record_deltas["shared"])

    def test_unaccounted_difference_is_an_error(self):
        with self.assertRaises(ValueError):
            changes(stream("a"), stream("a"))


if __name__ == "__main__":
    main()
