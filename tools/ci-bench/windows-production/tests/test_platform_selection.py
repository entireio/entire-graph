"""The complete binary and discovery inventories are independent of the plan."""

from pathlib import Path
import json
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE / "tests"))

import linux_only
import plan_shards
import run_suites
import targets
import test_plan_shards
import test_verify_results
import verify_results


class PlatformSelectionTests(unittest.TestCase):
    def test_all_settings_compile_the_reviewed_packages(self):
        self.assertEqual({pkg.split("/")[-1]: len(set(names)) for pkg, names in linux_only.GO.items()},
                         {"cli": 22, "termsafe": 25})
        self.assertEqual((len(linux_only.HARNESS), len(linux_only.EVIDENCE)), (16, 4))
        for file in ("settings.json", "settings.darwin-arm64.json", "settings.linux-amd64.json"):
            settings = plan_shards.load_settings(HERE / file)
            packages = {row["importPath"] for row in settings["heavyPackages"]}
            self.assertLessEqual(set(linux_only.GO), packages)
        native = {"TestAgentSearchExactNameSweepPartsCoverEveryFamily",
                  "TestWritersDoNotAllocateTheWholeStream", "TestJSONWriterSmallWriteDoesNotAllocateTheFullFlushBuffer"}
        for names in linux_only.GO.values():
            self.assertEqual(len(names), len(set(names)))
            self.assertTrue(native.isdisjoint(names))

    def test_exact_go_partition_keeps_new_roots_and_full_listings(self):
        for target in targets.TARGETS.values():
            for package, names in linux_only.GO.items():
                with self.subTest(target=target.name, package=package):
                    binary = "package" + target.binary_suffix
                    settings = test_plan_shards.settings(package, binary)
                    settings["target"] = target.name
                    fresh = {names[0] + "New": "Test", "FuzzNew": "Fuzz", "ExampleNew": "Example"}
                    kinds = {**dict.fromkeys(names, "Test"), **fresh}
                    inventory = test_plan_shards.normalized_inventory(
                        package, binary, [{"name": k, "kind": v} for k, v in kinds.items()])
                    inventory["targetEnvironment"] = target.environment
                    plan = plan_shards.create_plan([inventory], settings, {}, {})
                    failures = []
                    assigned, _, listings = verify_results.validate_plan(plan, [inventory], failures, target)
                    self.assertEqual(failures, [])
                    self.assertEqual(listings[package], kinds)
                    expected = kinds if target.goos == "linux" else fresh
                    self.assertCountEqual(assigned, [(package, name) for name in expected])
                    self.assertEqual(plan["historicalWeights"]["defaultedCount"], len(expected))
                    self.assertTrue(all(shard["rootCount"] for shard in plan["shards"]))
                    inventory["roots"][0]["name"] += "Renamed"
                    with self.assertRaisesRegex(ValueError, "missing Linux-only"):
                        plan_shards.create_plan([inventory], settings, {}, {})
                    verify_results.validate_plan(plan, [inventory], failures, target)
                    self.assertTrue(any("missing Linux-only" in f for f in failures))

    def test_only_linux_may_supply_the_reviewed_go_results(self):
        fixture = test_verify_results.VerifyResultsTests()
        with mock.patch.object(linux_only, "GO", {"example/heavy": ("TestA",)}):
            for target in targets.TARGETS.values():
                with self.subTest(target=target.name), tempfile.TemporaryDirectory() as tmp:
                    args, report, _, shards, _ = fixture.make_fixture(Path(tmp), target)
                    self.assertEqual(fixture.run_verifier(args), 0)
                    info = json.loads(report.read_text())["inventory"]
                    self.assertEqual(info["compiledRootCount"], 3)
                    self.assertEqual(info["runnableRootCount"], 3 if target.goos == "linux" else 2)
                    paths = sorted(shards.rglob("shard-events.jsonl"))
                    if target.goos == "linux":
                        for path in paths:
                            events = [json.loads(line) for line in path.read_text().splitlines()]
                            for event in events:
                                if event.get("Test") == "TestA" and event["Action"] == "pass":
                                    event["Action"] = "skip"
                            test_verify_results.write_jsonl(path, events)
                        error = "Linux-only test skipped"
                    else:
                        with paths[0].open("a") as output:
                            print(json.dumps(dict(Package="example/heavy", Test="TestA", Action="run")), file=output)
                        error = "unassigned root"
                    self.assertEqual(fixture.run_verifier(args), 1)
                    self.assertIn(error, str(json.loads(report.read_text())["failures"]))

    def test_reviewed_package_cannot_move_to_unverified_execution(self):
        fixture = test_verify_results.VerifyResultsTests()
        with tempfile.TemporaryDirectory() as tmp:
            args, report, *_ = fixture.make_fixture(Path(tmp))
            with mock.patch.object(linux_only, "GO", {"example/other": ("TestA",)}):
                self.assertEqual(fixture.run_verifier(args), 1)
            self.assertIn("left out of the compiled inventory", report.read_text())

    def test_discovery_keeps_unknown_methods_and_refuses_stale_or_duplicate_ids(self):
        old, new = (mock.Mock() for _ in range(2))
        old.id.return_value, new.id.return_value = "suite.case", "suite.case_new"
        for host in ("linux", "darwin", "win32"):
            self.assertEqual(run_suites.select([old, new], ["suite.case"], host),
                             [old, new] if host == "linux" else [new])
            for tests, names in (([new], ["suite.case"]), ([old, old], []), ([old], ["suite.case"] * 2)):
                with self.assertRaises(ValueError):
                    run_suites.select(tests, names, host)
