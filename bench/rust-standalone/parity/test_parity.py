"""Run with python3 -B bench/rust-standalone/parity/test_parity.py."""
import io
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

# Load the local scripts explicitly, avoiding a possible installed coverage package.
audit = runpy.run_path(str(Path(__file__).with_name("coverage.py")))["main"]
replay = runpy.run_path(str(Path(__file__).with_name("replay.py")))


class ParityTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.log = self.root / "tests.jsonl"
        self.log.write_text('{"Action":"pass","Test":"TestA"}\n{"Action":"pass"}\n')
        (self.root / "fixtures").mkdir()
        (self.root / "fixtures/a.json").write_text("{}")
        row = dict(Test="TestA", Kind="parse", Expected=1, inputs=1,
                   key="tree", capture="a", status="equal")
        (self.root / "replay.jsonl").write_text(json.dumps(row) + "\n")

    def report(self, *args, exit_code=0):
        argv = ["coverage.py", str(self.root), *map(str, args)]
        with patch.object(sys, "argv", argv), patch.object(sys, "stdout", io.StringIO()):
            if exit_code:
                with self.assertRaises(SystemExit) as result:
                    audit()
                self.assertEqual(result.exception.code, exit_code)
            else:
                audit()
        return json.loads((self.root / "coverage.json").read_text())

    def test_replay_rejects_an_identical_wrong_profile(self):
        a, b = self.root / "go.ndjson", self.root / "rust.ndjson"
        a.write_bytes(b'{"profile":"fast"}\n{"record_type":"summary","stats":{"files":1}}\n')
        b.write_bytes(a.read_bytes())
        with self.assertRaisesRegex(ValueError, "full snapshot header"):
            replay["compare_streams"]([a, b], profile="full")

    def test_full_profile_cannot_reuse_fast_snapshot(self):
        repo = self.root / "repo"
        repo.mkdir()
        (self.root / "go.ndjson").write_text(json.dumps({"repo_root": str(repo), "profile": "fast"}))
        stamp = self.root / "go.sha256"
        stamp.write_text("binary")
        with patch("subprocess.run") as run:
            run.return_value.returncode = 0
            replay["execute"](self.root, "go", "mock", "binary", 10, profile="full")
            self.assertEqual(run.call_args.args[0], ["mock", "--profile", "full", repo.resolve()])
        self.assertEqual(stamp.read_text(), "full:binary")

    def test_cache_requires_digest_and_resolved_root(self):
        repo = self.root / "repo"
        repo.mkdir()
        stream = self.root / "go.ndjson"
        (self.root / "go.sha256").write_text("current")
        with patch("subprocess.run") as run:
            run.return_value.returncode = 0
            for root, digest, calls in [(repo, "current", 0), (repo, "new", 1),
                                        (self.root / "old", "new", 2)]:
                stream.write_text(json.dumps({"repo_root": str(root)}) + "\n")
                replay["execute"](self.root, "go", "mock", digest, 1)
                self.assertEqual(run.call_count, calls)

    def test_truncated_streams_never_match(self):
        a, b = self.root / "go", self.root / "rust"
        a.write_text('{}\n{"record_type":"summary","stats":{"files":0}}\n')
        b.write_text("{}\n")
        self.assertEqual(replay["compare_streams"]([a, b])["status"], "different")
        a.write_text(b.read_text())
        with self.assertRaisesRegex(ValueError, "no summary"):
            replay["compare_streams"]([a, b])

    def test_unreplayed_fixture_fails_audit(self):
        (self.root / "fixtures/b.json").write_text("{}")
        self.assertEqual(self.report(exit_code=1)["summary"]["pending_captures"], 1)

    def test_missing_and_unfinished_tests_fail_audit(self):
        names = self.root / "list"
        names.write_text("TestA\nTestB\nTestC\n")
        self.log.write_text('{"Action":"run","Test":"TestB"}\n' + self.log.read_text())
        result = self.report("--list", names, exit_code=1)
        self.assertEqual(result["missing_tests"], ["TestC"])
        self.assertEqual(result["unfinished_tests"], ["TestB"])

    def test_continuation_does_not_erase_package_failure(self):
        self.log.write_text('{"Action":"fail"}\n' + self.log.read_text())
        summary = self.report(exit_code=1)["summary"]
        self.assertEqual(summary["package_outcomes"], ["fail", "pass"])
        self.assertEqual(summary["package"], "fail")

    def test_go_pass_without_rust_dispatch_is_not_direct_coverage(self):
        summary = self.report("--direct", self.root, exit_code=1)["summary"]
        self.assertEqual(summary["direct_tests_invoking_rust"], 0)

    def test_cancellation_requires_started_process_and_passing_assertion(self):
        events = self.root / "events"
        events.mkdir()
        path = events / "direct-1.json"
        cause = "context deadline exceeded"
        event = dict(Test="TestA", Started=True, Error=cause, Cancellation=cause,
                     ProcessError="signal: killed", Records=0)
        path.write_text(json.dumps(dict(event, Started=False)))
        summary = self.report("--direct", self.root, exit_code=1)["summary"]
        self.assertEqual(summary["direct_verified_cancellations"], {})
        path.write_text(json.dumps(event))
        summary = self.report("--direct", self.root)["summary"]
        self.assertEqual(summary["direct_verified_cancellations"], {cause: 1})
        self.assertEqual(summary["direct_tests_passing_with_rust_records"], 0)
        self.log.write_text('{"Action":"fail","Test":"TestA"}\n{"Action":"fail"}\n')
        summary = self.report("--direct", self.root, exit_code=1)["summary"]
        self.assertEqual(summary["direct_verified_cancellations"], {})


if __name__ == "__main__":
    unittest.main()
