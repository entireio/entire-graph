"""Check tier coverage in the native CI harness without running the tiers."""

import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts"))
import go_test_tiers as tiers
sys.path.pop(0)


class GoTestTiers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.runner = Path(temp.name) / ("tiers.exe" if os.name == "nt" else "tiers")
        subprocess.run(
            ["go", "build", "-o", str(cls.runner), "scripts/go-test-tiers.go"],
            cwd=ROOT, check=True, env=tiers.go_env(),
        )

    def plan(self, root, error=None):
        if root != ROOT and not (root / "go.mod").exists():
            (root / "go.mod").write_text("module sample\n\ngo 1.23\n", encoding="utf-8")
        result = subprocess.run(
            [str(self.runner), "-plan"], cwd=root, input=tiers.inventory(root).decode("utf-8"),
            text=True, encoding="utf-8", capture_output=True,
        )
        if error is not None:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def tasks(self):
        reader = Path(__file__).resolve().with_name("read_mise_tasks.go")
        return json.loads(subprocess.check_output(
            ["go", "run", str(reader)], cwd=ROOT, env=tiers.go_env(),
        ))

    def test_local_gate_runs_only_the_local_tier_and_full_has_no_replay(self):
        tasks = self.tasks()

        def steps(root):
            seen = set()

            def visit(invocation):
                if invocation in seen:
                    return
                seen.add(invocation)
                name = invocation.split()[0]
                for dependency in tasks[name].get("depends", []):
                    visit(dependency)

            visit(root)
            return seen

        local, full = steps("check"), steps("check:full")
        self.assertIn("test:local", local)
        self.assertEqual({s for s in local if s.startswith("test:tier ")}, {"test:tier local"})
        self.assertFalse(any(s.startswith("test:tier ") for s in full))
        for invocation in local | full:
            name = invocation.split()[0]
            run = tasks[name].get("run", [])
            for command in [run] if isinstance(run, str) else run:
                self.assertIsInstance(command, str, invocation)
                if invocation in local:
                    self.assertFalse(command.startswith("go test "), invocation)
                if "scripts/go_test_tiers.py" in command:
                    self.assertEqual(invocation, "test:tier local")

    def test_area_tasks_inherit_plain_suite_isolation(self):
        tasks = self.tasks()
        tier = tasks["test:tier"]
        self.assertEqual(tier["run"], "python3 -B scripts/go_test_tiers.py")
        self.assertEqual(tier["depends"], ["build:rust"])
        for area in ("local", "search", "repo", "cache", "diff-risk", "robustness"):
            task = tasks["test:" + area]
            self.assertEqual(task["depends"], ["test:tier " + area])
            self.assertNotIn("run", task)
        with mock.patch.dict(os.environ, {**tier["env"], "GIT_TERMINAL_PROMPT": "1"}, clear=True):
            env = tiers.go_env()
        self.assertEqual(env["GIT_TERMINAL_PROMPT"], "0")
        for key, value in tasks["test"]["env"].items():
            self.assertEqual(env.get(key), value, key)

    def test_selector_byte_limit_and_exact_partition(self):
        limit = (24 if os.name == "nt" else 96) * 1024
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "scripts").mkdir()
            (root / "scripts/go-test-tiers.txt").write_text(
                "local a_test.go\nrepo b_test.go\n", encoding="utf-8",
            )
            header = 'package sample\nimport "testing"\n'
            (root / "b_test.go").write_text(
                header + "func TestOther(t *testing.T) {}\n", encoding="utf-8",
            )
            # Including the anchors, parentheses and |, the first two roots
            # use exactly the budget, then one byte more on the next pass.
            for extra in (0, 1):
                first = "TestA".ljust(limit - 10 + extra, "x")
                names = [first, "TestB", "TestC"]
                (root / "a_test.go").write_text(
                    header + "".join(f"func {n}(t *testing.T) {{}}\n" for n in names),
                    encoding="utf-8",
                )
                batches = self.plan(root)["local"]
                expected = [names[:2], names[2:]] if not extra else [names[:1], names[1:]]
                self.assertEqual(len(batches), len(expected))
                for args, batch in zip(batches, expected):
                    self.assertLessEqual(len(args[4].encode()), limit)
                    self.assertEqual(args[4], "^(" + "|".join(batch) + ")$")
                    self.assertEqual(args[5:], ["."])
            oversized = "TestX".ljust(limit - 3, "x")
            (root / "a_test.go").write_text(
                header + f"func {oversized}(t *testing.T) {{}}\n", encoding="utf-8",
            )
            self.plan(root, "test name too long")

    def test_group_output_and_failures_preserve_commands_and_stop_later_batches(self):
        split = [["test", "-run", name, "./split"] for name in ("TestA", "TestB", "TestC")]
        whole = ["test", "./one", "./two"]
        calls = []

        def stand_in(cmd, **kwargs):
            self.assertEqual(kwargs["env"]["GIT_TERMINAL_PROMPT"], "0")
            self.assertEqual(kwargs["stderr"], subprocess.STDOUT)
            calls.append(cmd[1:])
            label = cmd[3] if "-run" in cmd else "whole"
            kwargs["stdout"].write((label + "\n").encode())
            return subprocess.CompletedProcess(cmd, 0 if label == "TestA" else 29)

        output = io.BytesIO()
        with mock.patch.object(subprocess, "run", side_effect=stand_in), \
                mock.patch.object(sys, "stdout", buffer=output), self.assertRaises(SystemExit) as failure:
            tiers.execute([*split, whole])
        self.assertEqual([cmd for cmd in calls if "-run" in cmd], split[:2])
        self.assertEqual(calls.count(whole), 1)
        self.assertIn(output.getvalue(), [b"TestA\nTestB\nwhole\n", b"whole\nTestA\nTestB\n"])
        for failed in (split[1], whole):
            self.assertIn("go " + " ".join(failed) + " failed with exit code 29", str(failure.exception))

        with mock.patch.object(subprocess, "run", side_effect=OSError("cannot start")):
            self.assertIn("go test ./one ./two", tiers.run_group([whole], io.BytesIO()))

    def test_every_repository_test_file_has_one_tier(self):
        plan = self.plan(ROOT)
        self.assertEqual(set(plan), {"local", "search", "repo", "cache", "diff-risk", "robustness"})
        for package, area in [
            ("./internal/corpus", "local"),
            ("./internal/gitutil", "repo"),
            ("./cmd/graph-bench", "robustness"),
            ("./tools/mergebasecompare", "diff-risk"),
        ]:
            self.assertEqual(
                [key for key, tasks in plan.items() for args in tasks if package in args],
                [area], package,
            )

    def test_search_session_replay_identity_runs_only_in_search(self):
        plan = self.plan(ROOT)
        for root in [
            "TestCombinedReplayIdentityReviewMatchesProducerAndVerifyMode",
            "TestCombinedReplayIdentityReviewRecordEchoRearmsEveryIdentity",
            "TestCombinedReplayIdentityReviewUnknownProducerNeverMatches",
        ]:
            with self.subTest(root=root):
                selected = [
                    area for area, tasks in plan.items() for args in tasks
                    if "./internal/cli" in args
                    and ("-run" not in args or re.search(args[args.index("-run") + 1], root))
                ]
                self.assertEqual(selected, ["search"])

    def test_new_file_in_an_existing_area_still_needs_a_tier(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "scripts").mkdir()
            (root / "internal/cli").mkdir(parents=True)
            (root / "scripts/go-test-tiers.txt").write_text(
                "search internal/cli/search_test.go\n", encoding="utf-8",
            )
            for name in ["search_test.go", "search_new_test.go"]:
                (root / "internal/cli" / name).write_text("package cli\n", encoding="utf-8")
            self.plan(root, "internal/cli/search_new_test.go has no tier")

    def test_missing_duplicate_unknown_and_deleted_files_fail(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "scripts").mkdir()
            manifest = root / "scripts/go-test-tiers.txt"
            path = "unassigned_test.go"
            (root / path).write_text("//go:build excluded\n\npackage sample\n", encoding="utf-8")
            for text, message in [
                ("", path + " has no tier"),
                (f"repo {path}\nlocal {path}\n", "duplicate tier"),
                (f"other {path}\n", "expected one of"),
                (f"local {path}\nlocal deleted_test.go\n", "stale test paths"),
            ]:
                with self.subTest(text=text):
                    manifest.write_text(text, encoding="utf-8")
                    self.plan(root, message)

    def test_exact_active_roots_including_external_tests_and_fuzz_seeds(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "go.mod").write_text("module sample\n\ngo 1.23\n", encoding="utf-8")
            (root / "scripts").mkdir()
            (root / "testdata").mkdir()
            (root / "testdata/sample_test.go").write_text("fixture", encoding="utf-8")
            (root / "scripts/go-test-tiers.txt").write_text(
                "local a_test.go\nsearch b_test.go\nrepo inactive_test.go\n", encoding="utf-8",
            )
            (root / "inactive_test.go").write_text(
                "//go:build excluded\n\npackage sample\n", encoding="utf-8",
            )
            (root / "a_test.go").write_text('''package sample
import "testing"
func TestMain(m *testing.M) {}
func TestA(t *testing.T) {}
func Testalias() {}
func FuzzRoot(f *testing.F) {}
func Example() { // Output:
}
func Example_noOutput() {}
type S struct{}
func (S) TestMethod() {}
const source = "func TestFake(t *testing.T) {}"
''', encoding="utf-8")
            (root / "b_test.go").write_text('''package sample_test
import "testing"
func TestAB(t *testing.T) {}
func BenchmarkOther(b *testing.B) {}
''', encoding="utf-8")
            plan = self.plan(root)
            self.assertEqual(set(plan), {"local", "search"})
            candidates = ["TestA", "TestAB", "TestMain", "TestMethod", "Testalias", "TestFake",
                          "FuzzRoot", "Example", "Example_noOutput", "BenchmarkOther"]
            for area, expected in [("local", ["TestA", "FuzzRoot", "Example"]), ("search", ["TestAB"])]:
                args, = plan[area]
                self.assertEqual(args[:4], ["test", "-timeout", "30m", "-run"])
                self.assertEqual(args[5:], ["."])
                self.assertEqual([n for n in candidates if re.search(args[4], n)], expected)


if __name__ == "__main__":
    unittest.main()
