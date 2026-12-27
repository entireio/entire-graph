"""Offline checks for the function recall benchmark."""

from contextlib import redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import recall


PIN = "1" * 40
LOCAL = recall.Corpus("graph", "Go", "file:///unused", PIN)


def symbol(name, path):
    return dict(record_type="symbol", id=name, name=name, qualified_name=name,
                file_path=path, kind="function", language="Go", start_line=2)


def call(test, function, resolution="package"):
    return dict(record_type="relation", type="CALLS", from_id=test, to_id=function,
                resolution=resolution)


def cases(*records):
    return recall.test_cases(iter([dict(commit=PIN, profile="full"), *records,
                                   dict(record_type="summary")]), LOCAL)


class Labels(unittest.TestCase):
    def test_only_two_pinned_public_sources(self):
        lock = {"local/one": recall.PUBLIC_PINS["Python"], "local/two": recall.PUBLIC_PINS["Java"],
                "local/unrelated": "9" * 40}
        with patch.object(recall, "run", return_value=json.dumps(lock)) as run:
            sources = list(recall.corpora({}))
        run.assert_called_once_with(recall.ROOT, {}, "git", "show",
                                    f"{recall.GRAPH_PIN}:bench/repos.lock.json")
        self.assertEqual([s.language for s in sources], ["Go", "Python", "Java"])
        self.assertEqual(sources[0].source, recall.ROOT.as_uri())
        self.assertEqual([s.pin for s in sources[1:]], [lock["local/one"], lock["local/two"]])
        with patch.object(recall, "run", return_value="{}"), self.assertRaises(ValueError):
            list(recall.corpora({}))

    def test_mask_whole_identifiers(self):
        self.assertEqual(recall.mask("TestReadHTTPBodyHandlesEOF", "read_http_body"), "handles eof")
        self.assertEqual(recall.mask("test_trim_empty_trim", "trim"), "empty")
        self.assertEqual(recall.mask("TestOpenOpenFileFileFails", "OpenFile"), "fails")
        self.assertIsNone(recall.mask("TestBreadIsFresh", "Read"))
        self.assertEqual(recall.mask("TestRead", "Read"), "")

    def test_only_unambiguous_internal_calls(self):
        test = "TestClipValueBoundsInput"
        records = [
            symbol(test, "clip_test.go"), symbol("ClipValue", "clip.go"),
            symbol("Bounds", "bounds.go"), symbol("Input", "helpers_test.go"),
            call(test, "ClipValue"), call(test, "ClipValue"), call(test, "Input"),
            call(test, "unresolved"), call(test, "Bounds", "name_only"),
        ]
        target = recall.Target("clip.go", "function", 2, "ClipValue")
        expected = recall.Case(PIN, "bounds input", (target,))
        self.assertEqual(cases(*records), [expected])
        self.assertEqual(cases(*records, call(test, "Bounds")), [])
        self.assertEqual(cases(*records, symbol("Store", "store.go"),
                               symbol("TestStoreBoundsInput", "store_test.go"),
                               call("TestStoreBoundsInput", "Store")), [])

    def test_reject_incomplete_or_wrong_snapshot(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            recall.test_cases(iter([dict(commit=PIN, profile="full")]), LOCAL)
        with self.assertRaisesRegex(ValueError, "pin"):
            recall.test_cases(iter([dict(commit="stale", profile="full")]), LOCAL)

    def test_sampling_is_independent_of_snapshot_order(self):
        functions = [symbol(name, "lib.go") for name in ("Append", "Remove", "Find")]
        tests = [symbol(name, "lib_test.go") for name in
                 ("TestAppendTwice", "TestRemoveFirst", "TestFindAbsent")]
        links = [call(test["id"], fn["id"]) for test, fn in zip(tests, functions)]
        with patch.object(recall, "SAMPLE", 2):
            selected = cases(*functions, *tests, *links)
            self.assertEqual(len(selected), 2)
            self.assertEqual(selected, cases(*reversed(tests), *functions, *reversed(links)))
            blocked = {hashlib.sha256(selected[0].query.encode()).hexdigest()}
            records = [dict(commit=PIN, profile="full"), *tests, *functions, *links,
                       dict(record_type="summary")]
            remaining = recall.test_cases(iter(records), LOCAL, blocked)
            self.assertNotIn(selected[0], remaining)
            self.assertEqual(len(remaining), 2)

    def test_reserved_query_or_any_target_excludes_the_whole_case(self):
        case = recall.Case(PIN, "Limit   overflow", (
            recall.Target("lib.py", "method", 2, "Box.put"),
            recall.Target("alt.rs", "function", 7, "mod::other")))
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / "excluded"
            for value, expected in (("limit overflow", True), ("put", True),
                                    ("other", True), ("read", False)):
                path.write_text(hashlib.sha256(value.encode()).hexdigest() + "\n", encoding="ascii")
                self.assertEqual(case.excluded(recall.exclusions(path)), expected)
            path.write_text("bad digest", encoding="ascii")
            with self.assertRaisesRegex(ValueError, "digest"):
                recall.exclusions(path)

    def test_commit_has_distinct_searchable_postimages(self):
        modified = dict(kind="method", name="Box.open", type="body_changed", after_start_line=8)
        added = dict(kind="function", name="close", type="added", after_start_line=20)
        diff = dict(base="parent", head=PIN, files=[
            dict(path="a.py", changes=[modified, modified, added, dict(kind="method", type="removed"),
                                      dict(kind="class", type="added")]),
            dict(path="b.py", changes=[modified]),
        ])
        self.assertEqual(recall.commit_case(diff, "parent", PIN, "change access"),
                         recall.Case(PIN, "change access", (
                             recall.Target("a.py", "function", 20, "close"),
                             recall.Target("a.py", "method", 8, "Box.open"),
                             recall.Target("b.py", "method", 8, "Box.open"))))
        with self.assertRaisesRegex(ValueError, "revisions"):
            recall.commit_case(diff, "wrong", PIN, "change access")
        self.assertIsNone(recall.commit_case(dict(diff, files=[]), "parent", PIN, "docs"))


class Scoring(unittest.TestCase):
    def test_cutoffs_count_raw_positions_and_distinct_targets(self):
        gold = tuple(recall.Target("lib.py", "method", line, "Box.put") for line in (5, 10, 15, 20))
        case = recall.Case(PIN, "store data", gold)
        hits = [dict(kind="class")] * 41
        for position, line in ((10, 5), (11, 10), (12, 10), (40, 15), (41, 20)):
            hits[position - 1] = dict(file_path="lib.py", kind="method", symbol_start_line=line,
                                      qualified_name="Box.put")
        hits[0] = dict(hits[10], file_path="other.py")
        hits[1] = dict(hits[10], qualified_name="Other.put")
        answer = dict(commit=PIN, profile="full", query=case.query, results=hits)
        self.assertEqual(recall.recall(case, answer), [0.25, 0.75])
        self.assertEqual(recall.recall(case, dict(answer, results=[])), [0, 0])
        with self.assertRaisesRegex(ValueError, "wrong commit"):
            recall.recall(case, dict(answer, commit="stale"))
        with self.assertRaisesRegex(ValueError, "different query"):
            recall.recall(case, dict(answer, query="wrong"))

    def test_macro_average_keeps_misses_and_incomplete_queries(self):
        target = recall.Target("a.py", "function", 1, "fill")
        cases = [recall.Case(PIN, "empty", (target,)),
                 recall.Case(PIN, "add", (target, recall.Target("b.py", "function", 1, "fill")))]
        hit = dict(file_path="a.py", kind="function", symbol_start_line=1, qualified_name="fill")
        miss = dict(commit=PIN, profile="full", partial_failures=[], query="empty", results=[])
        partial = dict(miss, query="add", results=[hit], partial_failures=[{}])
        with tempfile.TemporaryDirectory() as scratch, \
                patch.object(recall, "run", side_effect=["", json.dumps(miss), json.dumps(partial)]):
            row = recall.evaluate(Path(scratch) / "fixture", {}, "graph", LOCAL, "commit-subject", cases)
        self.assertEqual(row["queries"], 2)
        self.assertEqual(row["queries_with_partial_failures"], 1)
        self.assertEqual((row["recall@10"], row["recall@40"]), (0.25, 0.25))

    def test_nonzero_status_is_not_automatically_a_miss(self):
        with self.assertRaisesRegex(RuntimeError, "failed"):
            recall.run(".", {}, sys.executable, "-c", "raise SystemExit(1)", ok=(0, 2))
        self.assertEqual(recall.run(".", {}, sys.executable, "-c",
                                    "print('[]'); raise SystemExit(2)", ok=(0, 2)), "[]\n")


class LocalHistory(unittest.TestCase):
    """Only fixture URLs reach Git. Exercise the real label and query binaries."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.scratch = Path(temp.name)
        self.env = recall.environment(self.scratch)
        self.source = self.scratch / "source"
        self.source.mkdir()
        self.git("init", "--quiet")
        self.graph = Path(os.environ.get("ENTIRE_GRAPH_TEST_BIN", recall.ROOT / "entire-graph"))
        self.write("go.mod", "module example.invalid/limits\n\ngo 1.22\n")
        self.write("cap.go", "package limits\nfunc CapCount(n int) int { return n }\n")
        self.write("cap_test.go", 'package limits\nimport "testing"\n'
                   'func TestCapCountLimitsOverflow(t *testing.T) { CapCount(20) }\n')
        self.write("size.py", "def clamp_size(n):\n    return n\n")
        self.write("tests/test_size.py", "from size import clamp_size\n"
                   "def test_clamp_size_limits_overflow():\n    assert clamp_size(15) == 10\n")
        self.write("src/main/java/demo/Limit.java", "package demo;\npublic class Limit {\n"
                   "  public static int cropLength(int n) { return n; }\n}\n")
        self.write("src/test/java/demo/LimitTest.java", "package demo;\nclass LimitTest {\n"
                   "  @Test public void testCropLengthLimitsOverflow() { Limit.cropLength(12); }\n}\n")
        self.commit("Initial rules")
        self.write("cap.go", "package limits\nfunc CapCount(n int) int { "
                   "limitsOverflow := 10; return min(n, limitsOverflow) }\n")
        self.write("size.py", "def clamp_size(n):\n    limits_overflow = 10\n"
                   "    return min(n, limits_overflow)\n")
        self.write("src/main/java/demo/Limit.java", "package demo;\npublic class Limit {\n"
                   "  public static int cropLength(int n) { int limitsOverflow = 10; "
                   "return Math.min(n, limitsOverflow); }\n}\n")
        self.changed = self.commit("Limit overflow")
        self.write("missing.go", "package limits\nfunc MissingDefault() int { return 0 }\n")
        self.added = self.commit("Missing default")
        self.write("README.md", "Tiny limits example.\n")
        self.pin = self.commit("Describe the example")

    def git(self, *args):
        return recall.run(self.source, self.env, "git", *args).strip()

    def write(self, path, text):
        file = self.source / path
        file.parent.mkdir(exist_ok=True, parents=True)
        file.write_text(text, encoding="utf-8")

    def commit(self, message):
        self.git("add", ".")
        self.git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                 "commit", "-qm", message)
        return self.git("rev-parse", "HEAD")

    def test_single_command_both_classes_on_three_local_pins(self):
        fixtures = [recall.Corpus(lang.lower(), lang, self.source.as_uri(), self.pin)
                    for lang in ("Go", "Python", "Java")]
        queries = []
        measure = recall.recall

        def observe(case, answer):
            queries.append((case.commit, case.query, len(case.targets)))
            return measure(case, answer)

        output = io.StringIO()
        with patch.object(recall, "corpora", return_value=fixtures), \
                patch.object(recall, "recall", side_effect=observe), \
                patch.object(sys, "argv", ["recall", "--graph", str(self.graph)]), \
                patch.object(tempfile, "tempdir", str(self.scratch)), redirect_stdout(output):
            recall.main()
        self.assertEqual(queries, [(self.pin, "limits overflow", 1),
                                   (self.added, "Missing default", 1),
                                   (self.changed, "Limit overflow", 3)] * 3)
        rows = json.loads(output.getvalue())
        self.assertEqual([(r["repository"], r["class"], r["queries"]) for r in rows],
                         [(f.name, kind, n) for f in fixtures
                          for kind, n in (("test-name", 1), ("commit-subject", 2))])
        for row in rows:
            self.assertEqual(row["pin"], self.pin)
            self.assertEqual(row["queries_with_partial_failures"], 0)
            self.assertGreater(row["recall@10"], 0)
            self.assertLessEqual(row["recall@10"], row["recall@40"])
            self.assertLessEqual(row["recall@40"], 1)
        self.assertEqual(len({r["cases_sha256"] for r in rows[1::2]}), 1)
        self.assertEqual(self.git("rev-parse", "HEAD"), self.pin)
        self.assertFalse(list(self.scratch.glob("graph-recall-*")))

    def test_failure_cleans_up_without_publishing_partial_results(self):
        fixture = recall.Corpus("empty", "Unused", self.source.as_uri(), self.pin)
        output = io.StringIO()
        with patch.object(recall, "corpora", return_value=[fixture]), \
                patch.object(sys, "argv", ["recall", "--graph", str(self.graph)]), \
                patch.object(tempfile, "tempdir", str(self.scratch)), redirect_stdout(output):
            with self.assertRaisesRegex(ValueError, "no eligible test-name"):
                recall.main()
        self.assertEqual(output.getvalue(), "")
        self.assertFalse(list(self.scratch.glob("graph-recall-*")))

    def test_exclude_before_querying_historical_commits(self):
        blocked = frozenset([hashlib.sha256(b"clamp_size").hexdigest()])
        cases = recall.commit_cases(self.source, self.env, self.graph.resolve(), blocked)
        self.assertEqual([c.commit for c in cases], [self.added])


if __name__ == "__main__":
    unittest.main()
