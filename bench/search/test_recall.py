"""Offline checks for the function recall benchmark."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import recall


PIN = "1" * 40
LOCAL = recall.Corpus("graph", "Go", "file:///unused", PIN)


def symbol(name, path):
    return dict(record_type="symbol", id=name, name=name, qualified_name=name,
                file_path=path, kind="function", language="Go", start_line=2,
                signature=f"func {name}(t *testing.T)")


def call(test, function, resolution="package"):
    return dict(record_type="relation", type="CALLS", from_id=test, to_id=function,
                resolution=resolution)


def cases(*records, language="Go"):
    return recall.test_cases(iter([dict(commit=PIN, profile="full"), *records,
                                   dict(record_type="summary")]), LOCAL._replace(language=language))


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
        self.assertEqual(cases(*records[:2], dict(call(test, "ClipValue"),
                                                  provenance="AMBIGUOUS")), [])
        self.assertEqual(cases(*records, symbol("Store", "store.go"),
                               symbol("TestStoreBoundsInput", "store_test.go"),
                               call("TestStoreBoundsInput", "Store")), [])

    def test_only_test_declarations_supply_queries(self):
        for language, path, name, kind, signature, eligible in [
            ("Go", "cap_test.go", "TestCapLimits", "function",
             "func TestCapLimits(t *testing.T)", True),
            ("Go", "cap_test.go", "testCapLimits", "function",
             "func testCapLimits(t *testing.T)", False),
            ("Go", "cap_test.go", "TestCapLimits", "method",
             "func (s Suite) TestCapLimits(t *testing.T)", False),
            ("Go", "cap_test.go", "TestCapLimits", "function", "func TestCapLimits()", False),
            ("Go", "test/cap.go", "TestCapLimits", "function",
             "func TestCapLimits(t *testing.T)", False),
            ("Python", "tests/test_cap.py", "test_cap_limits", "function",
             "def test_cap_limits()", True),
            ("Python", "tests/test_cap.py", "TestCapLimits", "function",
             "def TestCapLimits()", False),
            ("Python", "tests/helpers.py", "test_cap_limits", "function",
             "def test_cap_limits()", False),
            ("Java", "CapTest.java", "capLimits", "method", "@Test void capLimits()", True),
            ("Java", "CapTest.java", "capLimits", "method",
             "@org.junit.jupiter.api.Test void capLimits()", True),
            ("Java", "CapTest.java", "testCapLimits", "method",
             "@TestOnly void testCapLimits()", False),
            ("Java", "CapTest.java", "testCapLimits", "method",
             '@Label("a @Test example") void testCapLimits()', False),
            ("Java", "CapTest.java", "testCapLimits", "method", "void testCapLimits()", False),
        ]:
            with self.subTest(path=path, signature=signature):
                caller = dict(symbol(name, path), language=language, kind=kind, signature=signature)
                target = dict(symbol("Cap", "src/cap" + Path(path).suffix), language=language)
                found = cases(caller, target, call(name, "Cap"), language=language)
                self.assertEqual([c.query for c in found], ["limits"] if eligible else [])

    def test_only_the_resolved_overload_can_score(self):
        test = dict(symbol("putEmpty", "BoxTest.java"), kind="method", language="Java",
                    signature="@Test void putEmpty()")
        first = dict(symbol("put", "Box.java"), kind="method", language="Java", id="int",
                     qualified_name="Box.put", signature="void put(int n)")
        second = dict(first, id="string", signature="void put(String s)")
        link = call("putEmpty", "string", "type_inferred")
        records = [test, first, second]
        self.assertEqual(cases(*records, dict(link, provenance="AMBIGUOUS"), language="Java"), [])
        self.assertEqual(cases(*records, link, call("putEmpty", "int"), language="Java"), [])
        case, = cases(*records, link, language="Java")
        hit = dict(file_path="Box.java", kind="method", qualified_name="Box.put",
                   section="related", start_line=2)
        answer = dict(commit=PIN, profile="full", query="empty",
                      results=[hit, dict(hit, signature=first["signature"])])
        self.assertEqual(recall.recall(case, answer), [0, 0])
        answer["results"].append(dict(hit, symbol_start_line=2, signature=second["signature"]))
        self.assertEqual(recall.recall(case, answer), [1, 1])

    def test_shared_query_requires_every_target_to_be_unambiguous(self):
        def method(owner, name, signature, key):
            return dict(symbol(name, owner + ".java"), language="Java", kind="method",
                        id=key, qualified_name=owner + "." + name, signature=signature)

        known = method("Box", "put", "void put(int n)", "put")
        other = method("Queue", "set", "void set(int n)", "int")
        overload = dict(other, id="string", signature="void set(String s)")
        tests = [method("BoxTest", "putEmpty", "@Test void putEmpty()", "box"),
                 method("QueueTest", "setEmpty", "@Test void setEmpty()", "queue"),
                 method("BoxTest", "putFull", "@Test void putFull()", "control")]
        link = call("box", "put", "type_inferred")
        second = call("queue", "int", "type_inferred")
        control = call("control", "put", "type_inferred")
        target = recall.Target("Box.java", "method", 2, "Box.put")
        empty = recall.Case(PIN, "empty", (target,))
        full = recall.Case(PIN, "full", (target,))
        self.assertEqual(cases(*tests, known, link, language="Java"), [empty])
        duplicate = dict(tests[0], id="again")
        self.assertEqual(cases(*tests, duplicate, known, link, dict(link, from_id="again"),
                               language="Java"), [empty])

        for reason, declarations, links in [
            ("unresolved overload", [dict(other, signature=""), dict(overload, signature="")],
             [second]),
            ("ambiguous link", [other], [dict(second, provenance="AMBIGUOUS")]),
            ("unresolved link", [other], [dict(second, resolution="none")]),
            ("name only", [other], [dict(second, resolution="name_only")]),
            ("two named overloads", [other, overload], [second, dict(second, to_id="string")]),
            ("different known target", [other], [second]),
        ]:
            for order in ([link, *links], [*links, link]):
                with self.subTest(reason=reason, known_first=order[0] == link):
                    self.assertEqual(cases(*tests, known, *declarations, *order, control,
                                           language="Java"), [full])

    def test_reject_incomplete_or_wrong_snapshot(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            recall.test_cases(iter([dict(commit=PIN, profile="full")]), LOCAL)
        with self.assertRaisesRegex(ValueError, "pin"):
            recall.test_cases(iter([dict(commit="stale", profile="full")]), LOCAL)
        header = dict(commit=PIN, profile="syntax-only")
        summary = dict(record_type="summary")
        with self.assertRaisesRegex(ValueError, "after snapshot summary"):
            list(recall.checked_records(iter([header, summary, summary]), PIN, "syntax-only", "a"))
        with self.assertRaisesRegex(ValueError, "profile"):
            list(recall.checked_records(iter([header, summary]), PIN, "full", "a"))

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
        symbols = [dict(symbol("Box.open", path), kind="method", start_line=8)
                   for path in ("a.py", "b.py")]
        symbols.append(dict(symbol("close", "a.py"), start_line=20))
        self.assertEqual(recall.commit_case(diff, "parent", PIN, "change access", symbols),
                         recall.Case(PIN, "change access", (
                             recall.Target("a.py", "function", 20, "close"),
                             recall.Target("a.py", "method", 8, "Box.open"),
                             recall.Target("b.py", "method", 8, "Box.open"))))
        with self.assertRaisesRegex(ValueError, "revisions"):
            recall.commit_case(diff, "wrong", PIN, "change access", symbols)
        self.assertIsNone(recall.commit_case(dict(diff, files=[]), "parent", PIN, "docs", []))
        with redirect_stderr(io.StringIO()) as errors:
            self.assertIsNone(recall.commit_case(diff, "parent", PIN, "change access", symbols[:-1]))
        self.assertIn("skipping subject", errors.getvalue())

    def test_signature_selects_only_the_changed_overload(self):
        first = dict(symbol("put", "Box.java"), kind="method", language="Java",
                     qualified_name="Box.put", signature="int put(int n)")
        second = dict(first, signature="int put(String s)")
        change = dict(kind="method", type="added", name="Box.put", after_start_line=2,
                      new_signature=second["signature"])
        diff = dict(base="parent", head=PIN, files=[dict(path="Box.java", changes=[change])])
        case = recall.commit_case(diff, "parent", PIN, "new entry", [first, second])
        self.assertEqual(case.targets, (recall.Target("Box.java", "method", 2, "Box.put",
                                                     second["signature"]),))
        with redirect_stderr(io.StringIO()):
            for records in ([first], [second, second]):
                self.assertIsNone(recall.commit_case(diff, "parent", PIN, "new entry", records))


class Scoring(unittest.TestCase):
    def test_compact_declaration_locations_keep_raw_ranks(self):
        target = recall.Target("a.go", "function", 7, "Read")
        case = recall.Case(PIN, "bytes", (target,))
        for section in ("related", "covering-test"):
            with self.subTest(section=section):
                hit = dict(file_path="a.go", kind="function", start_line=7, section=section,
                           symbol_name="Read")
                misses = [dict(hit, start_line=8), dict(hit, section=""),
                          dict(hit, symbol_start_line=8), dict(hit, symbol_name="Other"),
                          dict(hit, qualified_name="Other.Read"), dict(hit, start_line=None),
                          dict(kind="method"), dict(hit, file_path="b.go")]
                answer = dict(commit=PIN, profile="full", query=case.query, results=misses)
                self.assertEqual(recall.recall(case, answer), [0, 0])
                answer["results"] = misses + [dict(kind="class")] * 2 + [hit]
                self.assertEqual(recall.recall(case, answer), [0, 1])
                answer["results"] = [dict(hit, symbol_name=None, qualified_name="Read")]
                self.assertEqual(recall.recall(case, answer), [1, 1])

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
        # One revision selection (update-ref and an absent policy), then two queries.
        responses = ["", "", json.dumps(miss), json.dumps(partial)]
        with tempfile.TemporaryDirectory() as scratch, \
                patch.object(recall, "run", side_effect=responses):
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
                   'func TestCapCountLimitsOverflow(t *testing.T) { CapCount(20) }\n'
                   'func testCapCountHelper(t *testing.T) { CapCount(1) }\n')
        self.write("size.py", "def clamp_size(n):\n    return n\n")
        self.write("tests/test_size.py", "from size import clamp_size\n"
                   "def test_clamp_size_limits_overflow():\n    assert clamp_size(15) == 10\n"
                   "def TestClampSizeHelper():\n    return clamp_size(1)\n")
        self.write("src/main/java/demo/Limit.java", "package demo;\npublic class Limit {\n"
                   "  public static int cropLength(int n) { return n; }\n}\n")
        self.write("src/test/java/demo/LimitTest.java", "package demo;\nclass LimitTest {\n"
                   "  @Test public void testCropLengthLimitsOverflow() { Limit.cropLength(12); }\n"
                   "  @TestOnly public void cropLengthHelper() { Limit.cropLength(1); }\n}\n")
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

    def test_revision_policy_applies_to_labels_and_search(self):
        self.write("samples/sample.go", "package samples\nfunc SampleCounter() int { return 1 }\n")
        self.write("samples/sample_test.go", 'package samples\nimport "testing"\n'
                   'func TestSampleCounterStartsAtOne(t *testing.T) { SampleCounter() }\n')
        included = self.commit("SampleCounter")
        self.write(".graphignore", "samples/\n")
        self.write("counter.go", "package limits\nfunc UniqueCounter() int { return 1 }\n")
        visible = self.commit("UniqueCounter")
        self.write("samples/sample.go", "package samples\nfunc SampleCounter() int { return 2 }\n"
                   "func LimitsOverflow() int { return 3 }\n")
        pin = self.commit("Only examples changed")
        fixture = recall.Corpus("graph", "Go", self.source.as_uri(), pin)
        seen = []
        score = recall.recall

        def observe(case, answer):
            paths = [hit["file_path"] for hit in answer["results"]]
            seen.append((case.commit, case.query, paths))
            return score(case, answer)

        with patch.object(recall, "HISTORY", 3), \
                patch.object(recall, "recall", side_effect=observe):
            rows = recall.measure(fixture, self.graph, self.graph, self.scratch, frozenset())
        self.assertEqual([row["queries"] for row in rows], [1, 2])
        self.assertEqual([(rev, query) for rev, query, _ in seen],
                         [(pin, "limits overflow"), (visible, "UniqueCounter"),
                          (included, "SampleCounter")])
        for _, _, paths in seen[:2]:
            self.assertFalse(any(path.startswith("samples/") for path in paths))
        self.assertIn("counter.go", seen[1][2])
        self.assertIn("samples/sample.go", seen[2][2])
        self.assertEqual([p.name for p in (self.scratch / "graph").iterdir()], [".git"])
        self.assertEqual(self.git("rev-parse", "HEAD"), pin)
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_revision_policy_is_a_bounded_regular_blob(self):
        path = self.source / ".graphignore"
        rules = b"samples/\r\n# comment\r\n"
        path.write_bytes(rules)
        regular = self.commit("Record root policy")
        path.write_bytes(b"#" * ((1 << 20) + 1))
        oversized = self.commit("Oversized policy")
        # Build the link in Git only. Its target must never become policy text.
        oid = self.git("rev-parse", regular + ":.graphignore")
        self.git("update-index", "--cacheinfo", f"120000,{oid},.graphignore")
        linked = self.git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                          "commit-tree", self.git("write-tree"), "-p", oversized, "-m", "Link")
        self.git("update-ref", "refs/heads/link", linked)
        repo = self.scratch / "policy"
        self.git("clone", "--quiet", "--no-checkout", self.source.as_uri(), repo)
        recall.select_revision(repo, self.env, regular)
        self.assertEqual((repo / ".graphignore").read_bytes(), rules)
        for commit in (oversized, linked):
            with self.subTest(commit=commit), self.assertRaisesRegex(ValueError, "graphignore"):
                recall.select_revision(repo, self.env, commit)
            self.assertFalse((repo / ".graphignore").exists())
        self.assertEqual([p.name for p in repo.iterdir()], [".git"])

    @unittest.skipUnless(os.name == "posix", "requires catchable SIGTERM")
    def test_termination_stops_child_and_removes_clone(self):
        scratch = self.scratch / "temporary"
        scratch.mkdir()
        pid = self.scratch / "active"
        graph = self.scratch / "waiting-graph"
        graph.write_text(
            "#!/usr/bin/env python3\n"
            "import os, signal, time\n"
            "from pathlib import Path\n"
            f"assert Path('.git/HEAD').read_text().strip() == {self.pin!r}\n"
            f"Path({str(pid)!r}).write_text(str(os.getpid()))\n"
            "os.kill(os.getppid(), signal.SIGTERM)\n"
            "time.sleep(30)\n", encoding="utf-8")
        graph.chmod(0o700)
        command = (
            "import recall\n"
            f"recall.corpora = lambda env: [recall.Corpus('local', 'Go', "
            f"{self.source.as_uri()!r}, {self.pin!r})]\n"
            "recall.main()\n")
        try:
            result = subprocess.run([sys.executable, "-B", "-c", command, "--graph", graph],
                                    cwd=Path(recall.__file__).parent, capture_output=True,
                                    env=dict(self.env, TMPDIR=str(scratch)), timeout=15)
            self.assertEqual(result.returncode, -signal.SIGTERM, result.stderr)
            self.assertEqual(result.stdout, b"")
            self.assertEqual(list(scratch.iterdir()), [])
            with self.assertRaises(ProcessLookupError):
                os.kill(int(pid.read_text()), 0)
            pid.unlink()
        finally:
            if pid.exists():
                try:
                    os.kill(int(pid.read_text()), signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def test_merges_do_not_shorten_the_commit_window(self):
        def revision(subject, *parents):
            return self.git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                            "commit-tree", self.pin + "^{tree}", "-m", subject,
                            *(arg for parent in parents for arg in ("-p", parent)))

        # Two parallel merges put both eligible commits at the shallow boundary.
        side = revision("Add a default", self.changed)
        left = revision("Merge left", self.added, side)
        right = revision("Merge right", side, self.added)
        tip = revision("Combine merges", left, right)
        self.git("update-ref", "refs/heads/merges", tip)
        corpus = recall.Corpus("graph", "Go", self.source.as_uri(), tip)
        with patch.object(recall, "HISTORY", 2):
            _, row = recall.measure(corpus, self.graph, self.graph, self.scratch, frozenset())
        self.assertEqual(row["queries"], 2)

    def test_fetch_stops_at_a_complete_window_or_reports_missing_history(self):
        def fetch(name, source, limit):
            repo = self.scratch / name
            recall.run(self.scratch, self.env, "git", "init", "--quiet", repo)
            corpus = recall.Corpus(name, "Go", source.as_uri(), self.pin)
            with patch.object(recall, "HISTORY", limit):
                recall.fetch_pin(repo, self.env, corpus)
            return repo

        # The boundary is the parent, outside the one-commit window.
        shallow = fetch("short", self.source, 1)
        count = recall.run(shallow, self.env, "git", "rev-list", "--count", "HEAD")
        self.assertEqual(count.strip(), "2")
        # The same source cannot supply the parent for a longer window.
        with self.assertRaisesRegex(ValueError, "complete commit window"):
            fetch("long", shallow, 2)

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

    def overload_history(self):
        def overloads(number, text, subject):
            self.write("Box.java", f"class Box {{ int put(int n) {{ return n + {number}; }} "
                       f"int put(String s) {{ return s.length() + {text}; }} }}\n")
            return self.commit(subject)

        added = overloads(1, 1, "Add both entries")
        single = overloads(2, 1, "Change only one entry")
        both = overloads(3, 3, "Change both entries")
        self.write("Box.java", "class Box {}\n")
        self.commit("Remove both entries")
        return added, single, both

    def test_same_line_overloads_at_the_searched_revision(self):
        added, single, both = self.overload_history()
        with redirect_stderr(io.StringIO()) as errors:
            cases = {c.commit: c for c in recall.commit_cases(
                self.source, self.env, self.graph.resolve(), frozenset())}
        # A body-only change has no signature in the diff. Never guess which one.
        self.assertNotIn(single, cases)
        self.assertIn(f"{single}: skipping subject", errors.getvalue())
        for commit in (added, both):
            with self.subTest(commit=commit):
                case = cases[commit]
                self.assertEqual(len(case.targets), 2)
                hit = dict(file_path="Box.java", kind="method", symbol_start_line=1,
                           qualified_name="Box.put", signature="int put(int n)")
                answer = dict(commit=commit, profile="full", query=case.query, results=[hit, hit])
                self.assertEqual(recall.recall(case, answer), [0.5, 0.5])
                answer["results"].append(dict(hit, signature="int put(String s)"))
                self.assertEqual(recall.recall(case, answer), [1, 1])


if __name__ == "__main__":
    unittest.main()
