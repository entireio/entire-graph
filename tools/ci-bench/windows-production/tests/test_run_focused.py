import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run_focused  # noqa: E402


def events(*rows):
    return [json.dumps(dict(Action=action, Test=name)) for action, name in rows]


class FocusedTests(unittest.TestCase):
    def test_fixture_names_use_sorted_assignment_and_checked_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            archive = directory / "testdata" / "cases"
            archive.mkdir(parents=True)
            for name in ("b", "a", "c"):
                (archive / f"{name}.fixture").touch()
            inventory = ["TestCorpus01", "TestCorpus00", "TestCorpusInventory"]
            names = run_focused.corpus_paths(directory, ["cases/c", "cases/b", "TestCorpusInventory"], inventory)
            self.assertEqual(names, ["TestCorpus00/cases/c", "TestCorpus01/cases/b", "TestCorpusInventory"])
            with self.assertRaises(ValueError):
                run_focused.selection(run_focused.corpus_paths(directory, ["cases/typo"], inventory), inventory)
            with self.assertRaises(ValueError):
                run_focused.corpus_paths(directory, ["cases/a"], ["TestCorpus01"])

    def test_only_literal_paths_in_the_compiled_package(self):
        names = ["TestA", "TestB", "TestAnother", "BenchmarkBench"]
        self.assertEqual(run_focused.selection(["TestA/x.y", "TestB/1+2"], names),
                         r"^TestA$/^x\.y$|^TestB$/^1\+2$")
        for bad in [[], ["TestMissing"], ["TestA", "TestA"], ["TestA/"], ["TestA", "TestA/sub"],
                    ["BenchmarkBench"], ["Test.*"], ["TestA|TestB"]]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                run_focused.selection(bad, names)

    def test_parent_success_does_not_cover_missing_or_skipped_child(self):
        for child in [[], [("skip", "TestA/x")], [("pass", "TestA/y")], [("fail", "TestA/x")]]:
            with self.subTest(child=child), self.assertRaisesRegex(ValueError, "TestA/x"):
                run_focused.verify(events(*child, ("pass", "TestA"), ("pass", None)), ["TestA/x"])

    def test_requires_package_success_and_no_extra_roots(self):
        for rows in [[("pass", "TestA")], [("pass", "TestA"), ("pass", "TestB"), ("pass", None)],
                     [("pass", "TestA"), ("fail", None)]]:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                run_focused.verify(events(*rows), ["TestA"])

    def test_reports_descendant_skips_and_accepts_completed_tests(self):
        rows = events(("skip", "TestA/x"), ("pass", "TestA"), ("pass", None))
        self.assertIn("1 skipped", run_focused.verify(rows, ["TestA"]))
        self.assertIn("1 requested passed", run_focused.verify(
            events(("pass", "TestA/x"), ("pass", "TestA"), ("pass", None)), ["TestA/x"]))

    def test_rejects_unrequested_sibling_even_if_parent_passed(self):
        rows = events(("pass", "TestA/x"), ("pass", "TestA/y"), ("pass", "TestA"), ("pass", None))
        with self.assertRaisesRegex(ValueError, "unrequested"):
            run_focused.verify(rows, ["TestA/x"])

    def test_timeout_keeps_the_unfinished_test_and_failure_location(self):
        rows = [
            *events(("run", "TestA"), ("run", "TestA/child")),
            json.dumps({"Action": "output", "Test": "TestA/child", "Output": "    case_test.go:41: error"}),
            json.dumps({"Action": "output", "Output": "panic: test timed out after 10m"}),
            *events(("fail", None)),
        ]
        with self.assertRaisesRegex(ValueError, "timed out.*TestA/child=unfinished.*case_test.go:41"):
            run_focused.verify(rows, ["TestA"])


if __name__ == "__main__":
    unittest.main()
