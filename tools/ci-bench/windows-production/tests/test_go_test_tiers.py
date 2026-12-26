"""Check tier coverage in the native CI harness without running the tiers."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[4]


class GoTestTiers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.runner = Path(temp.name) / ("tiers.exe" if os.name == "nt" else "tiers")
        subprocess.run(
            ["go", "build", "-o", str(cls.runner), "scripts/go-test-tiers.go"],
            cwd=ROOT, check=True,
        )

    def plan(self, root, error=None):
        result = subprocess.run(
            [str(self.runner), "-plan"], cwd=root, text=True, capture_output=True,
        )
        if error is not None:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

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
