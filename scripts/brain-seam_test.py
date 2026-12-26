#!/usr/bin/env python3
"""Tests for brain-seam.py's pass/fail logic and summary.

They feed recorded `go test -json` lines and fake command results through the
script's runner; nothing builds Brain or touches the network.
"""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().with_name("brain-seam.py")
spec = importlib.util.spec_from_file_location("brain_seam", SCRIPT)
seam = importlib.util.module_from_spec(spec)
spec.loader.exec_module(seam)

COMMIT = "0123456789abcdef0123456789abcdef01234567"
IDENTITY = "60"


def events(package, *tests):
    """Recorded `go test -json` lines: (name, action[, output]) per test."""
    lines = []
    for name, action, *output in tests:
        lines.append(json.dumps({"Action": "run", "Package": package, "Test": name}))
        for text in output:
            lines.append(json.dumps({"Action": "output", "Package": package, "Test": name, "Output": text + "\n"}))
        lines.append(json.dumps({"Action": action, "Package": package, "Test": name, "Elapsed": 0.1}))
    return lines


def passing_integration():
    return 0, events(seam.INTEGRATION,
                     ("TestRealGraphIndexAndBrainInspection", "pass"),
                     ("TestRealGraphIndexAndBrainInspection/brief", "pass"),
                     ("TestRealProductsPreserveSharedAgentInstructions", "pass"))


def passing_live():
    return 0, events(seam.LIVE, *[(t, "pass") for t in seam.LIVE_TESTS])


class FakeRunner:
    """Answers each command the script runs from a table keyed by stage."""

    def __init__(self, **overrides):
        self.answers = {
            "rev-parse": (0, [COMMIT]),
            "version": (0, [json.dumps({"identity_revision": IDENTITY, "provider": "entire-graph"})]),
            "build": (0, []),
            "integration": passing_integration(),
            "live": passing_live(),
            "fixture": (0, []),
        }
        self.answers.update(overrides)
        self.fixture_failure = None       # (word in the command, status, output)
        self.recorded = {"manifest": IDENTITY, "entities": IDENTITY}
        self.calls = []

    def key(self, cmd):
        if "rev-parse" in cmd:
            return "rev-parse"
        if cmd[1:] == ["version", "--json"]:
            return "version"
        if cmd[:2] == ["go", "build"]:
            return "build"
        if cmd[:2] == ["go", "test"]:
            return "integration" if seam.INTEGRATION in cmd else "live"
        return "fixture"

    def __call__(self, cmd, cwd, env, timeout):
        self.calls.append(cmd)
        key = self.key(cmd)
        answer = self.answers[key]
        if isinstance(answer, BaseException):
            raise answer
        if key == "fixture":
            if self.fixture_failure and self.fixture_failure[0] in cmd:
                return self.fixture_failure[1:]
            if "history" in cmd:
                self.write_identities(env["XDG_DATA_HOME"])
        return answer

    def write_identities(self, data_home):
        store = os.path.join(data_home, "entire-brain", "repos", "r1")
        os.makedirs(os.path.join(store, "entities"))
        if self.recorded["manifest"] is not None:
            with open(os.path.join(store, "manifest.json"), "w") as f:
                json.dump({"sources": {"semantic": {"identity_revision": self.recorded["manifest"]}}}, f)
        if self.recorded["entities"] is not None:
            with open(os.path.join(store, "entities", "index.json"), "w") as f:
                json.dump({"identity_revision": self.recorded["entities"]}, f)


class SeamRun(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = tmp.name
        self.graph = os.path.join(self.tmp, "entire-graph")
        Path(self.graph).write_text("")
        self.brain = os.path.join(self.tmp, "brain")
        os.mkdir(self.brain)
        self.summary = os.path.join(self.tmp, "summary.md")
        old = tempfile.tempdir
        tempfile.tempdir = self.tmp
        self.addCleanup(setattr, tempfile, "tempdir", old)
        os.environ.pop("GITHUB_STEP_SUMMARY", None)

    def run_seam(self, runner):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = seam.main(["--brain", self.brain, "--graph", self.graph, "--summary", self.summary], runner)
        return code, Path(self.summary).read_text()

    def test_all_pass(self):
        code, summary = self.run_seam(FakeRunner())
        self.assertEqual(code, 0, summary)
        self.assertIn("- Result: passed", summary)
        self.assertIn(f"entire-brain/commit/{COMMIT}", summary)
        self.assertIn("- Run time: ", summary)
        self.assertIn("| `./tools/integration` | `TestRealGraphIndexAndBrainInspection` | pass |", summary)
        self.assertNotIn("TestRealGraphIndexAndBrainInspection/brief", summary)
        for key in seam.IDENTITY_KEYS:
            self.assertIn(f"| {key} | `{IDENTITY}` |", summary)
        self.assertNotIn("Problems:", summary)

    def test_required_test_missing(self):
        runner = FakeRunner(live=(0, events(seam.LIVE, (seam.LIVE_TESTS[0], "pass"))))
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn(f"- {seam.LIVE} {seam.LIVE_TESTS[1]}: did not run", summary)

    def test_required_test_skipped(self):
        runner = FakeRunner(live=(0, events(seam.LIVE, (seam.LIVE_TESTS[0], "pass"),
                                            (seam.LIVE_TESTS[1], "skip", "no entire graph provider"))))
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn(f"- {seam.LIVE} {seam.LIVE_TESTS[1]}: skip", summary)

    def test_gating_test_failing(self):
        runner = FakeRunner(integration=(1, events(seam.INTEGRATION,
                                                   ("TestRealGraphIndexAndBrainInspection", "fail", "header mismatch"),
                                                   ("TestRealProductsPreserveSharedAgentInstructions", "pass"))))
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn("- ./tools/integration TestRealGraphIndexAndBrainInspection: fail", summary)
        self.assertIn("header mismatch", summary)
        self.assertNotIn("go test exited", summary)

    def test_non_gating_test_failing(self):
        runner = FakeRunner(integration=(1, events(seam.INTEGRATION,
                                                   ("TestRealGraphIndexAndBrainInspection", "pass"),
                                                   ("TestRealProductsPreserveSharedAgentInstructions", "fail"))))
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 0, summary)
        self.assertIn("| `TestRealProductsPreserveSharedAgentInstructions` | fail (not gating: ", summary)
        self.assertIn("- Result: passed", summary)

    def test_go_test_exit_without_failing_test(self):
        # A build failure of the test package: no test ran, the exit is non-zero.
        lines = [json.dumps({"Action": "build-output", "ImportPath": "x", "Output": "undefined: Foo\n"}),
                 "FAIL\t./internal/cli [build failed]"]
        code, summary = self.run_seam(FakeRunner(live=(1, lines)))
        self.assertEqual(code, 1)
        self.assertIn(f"- {seam.LIVE}: no tests ran", summary)
        self.assertIn(f"- {seam.LIVE}: go test exited 1", summary)
        self.assertIn("undefined: Foo", summary)

    def test_brain_build_failing(self):
        runner = FakeRunner(build=(1, ["cmd/entire-brain/main.go:3:1: syntax error"]))
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn("- Result: failed", summary)
        self.assertIn(f"entire-brain/commit/{COMMIT}", summary)
        self.assertIn("| Brain build | `go build -o ", summary)
        self.assertIn("Brain build: `go build -o ", summary)
        self.assertIn("syntax error", summary)
        self.assertIn("did not run: the Brain build failed", summary)
        self.assertFalse(any(c[:2] == ["go", "test"] for c in runner.calls))

    def test_fixture_command_failing(self):
        runner = FakeRunner()
        runner.fixture_failure = ("backfill", 1, ["identity_revision mismatch: refusing diff"])
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn("identity fixture: `", summary)
        self.assertIn("entities backfill", summary)
        self.assertIn("refusing diff", summary)
        self.assertIn("not checked: a fixture command failed", summary)
        self.assertFalse(any("history" in c for c in runner.calls))
        self.assertTrue(runner.calls[-1][-1] == "stop", "Brain is stopped after a failure")

    def test_stage_timing_out_or_not_starting(self):
        runner = FakeRunner(**{"rev-parse": ("could not start: [Errno 2] No such file", [])})
        runner.fixture_failure = ("refresh", "timed out after 300s", ["indexing"])
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn("- Entire Brain commit: unknown", summary)
        self.assertIn("Brain commit: `git -C", summary)
        self.assertIn("could not start", summary)
        self.assertIn("timed out after 300s", summary)

    def test_unexpected_error_still_writes_summary(self):
        code, summary = self.run_seam(FakeRunner(live=RuntimeError("boom")))
        self.assertEqual(code, 1)
        self.assertIn("brain-seam.py stopped early: RuntimeError: boom", summary)
        self.assertIn("| `./tools/integration` | `TestRealGraphIndexAndBrainInspection` | pass |", summary)

    def test_recorded_identity_differs_from_build(self):
        runner = FakeRunner()
        runner.recorded = {"manifest": IDENTITY, "entities": "legacy"}
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn(f"identity_revision `legacy` from the {seam.ENTITIES_KEY}; the build under test reports `{IDENTITY}`",
                      summary)

    def test_both_recorded_identities_equal_but_wrong(self):
        runner = FakeRunner()
        runner.recorded = {"manifest": "0", "entities": "0"}
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertEqual(summary.count("the build under test reports `60`"), 2)

    def test_recorded_identity_missing_or_empty(self):
        runner = FakeRunner()
        runner.recorded = {"manifest": None, "entities": ""}
        code, summary = self.run_seam(runner)
        self.assertEqual(code, 1)
        self.assertIn(f"- Brain wrote no {seam.MANIFEST_KEY}", summary)
        self.assertIn(f"- Brain recorded no parser identity from the {seam.ENTITIES_KEY}", summary)

    def test_build_reports_no_identity(self):
        code, summary = self.run_seam(FakeRunner(version=(0, ['{"provider":"entire-graph"}'])))
        self.assertEqual(code, 1)
        self.assertIn("reported no identity_revision", summary)

    def test_build_identity_ignores_merged_stderr(self):
        self.assertEqual(seam.build_identity('warning: x\n{"identity_revision":"60"}'), "60")
        self.assertIsNone(seam.build_identity('{"identity_revision":""}'))
        self.assertIsNone(seam.build_identity("not json"))

    def test_graph_not_a_file(self):
        self.graph = os.path.join(self.tmp, "missing")
        code, summary = self.run_seam(FakeRunner())
        self.assertEqual(code, 1)
        self.assertIn("--graph must be an absolute path to a file", summary)


class Units(unittest.TestCase):
    def test_parse_go_test(self):
        lines = events("p", ("TestA", "pass", "ok line"), ("TestA/sub", "fail"), ("TestB", "skip")) + ["not json", "[]"]
        results, output = seam.parse_go_test(lines)
        self.assertEqual(results, {"TestA": "pass", "TestB": "skip"})
        self.assertIn("ok line", output)
        self.assertIn("not json", output)

    def test_find_identities_reads_every_file(self):
        with tempfile.TemporaryDirectory() as root:
            for repo, value in (("a", "60"), ("b", "")):
                os.makedirs(os.path.join(root, repo, "entities"))
                Path(root, repo, "manifest.json").write_text(json.dumps({"sources": {"semantic": {"identity_revision": value}}}))
            Path(root, "a", "entities", "index.json").write_text("{not json")
            Path(root, "a", "index.json").write_text(json.dumps({"identity_revision": "ignored"}))
            found = seam.find_identities(root)
        self.assertEqual(found, {seam.MANIFEST_KEY: ["60", ""], seam.ENTITIES_KEY: [""]})

    def test_run_command_never_raises(self):
        with contextlib.redirect_stdout(io.StringIO()):
            status, _ = seam.run_command([os.path.join(tempfile.gettempdir(), "no-such-binary-xyz")], None, None, 5)
        self.assertTrue(status.startswith("could not start"), status)
        with contextlib.redirect_stdout(io.StringIO()):
            status, _ = seam.run_command([sys.executable, "-c", "import time; time.sleep(5)"], None, None, 0.5)
        self.assertEqual(status, "timed out after 0.5s")
        with contextlib.redirect_stdout(io.StringIO()):
            status, output = seam.run_command([sys.executable, "-c", "import sys; print('out'); sys.exit(3)"],
                                              None, None, 30)
        self.assertEqual((status, output), (3, ["out"]))


if __name__ == "__main__":
    unittest.main()
