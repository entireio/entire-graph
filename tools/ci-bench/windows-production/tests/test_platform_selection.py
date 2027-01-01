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
import other_selection
import portable_go
import plan_shards
import run_suites
import targets
import test_plan_shards
import test_verify_results
import verify_results


class PlatformSelectionTests(unittest.TestCase):
    def test_all_settings_compile_the_reviewed_packages(self):
        self.assertEqual({pkg.split("/")[-1]: len(set(names)) for pkg, names in linux_only.GO.items()},
                         {"cli": 280, "termsafe": 25, "corpus": 2, "gitutil": 11, "sem": 756})
        self.assertEqual((len(linux_only.HARNESS), len(linux_only.EVIDENCE)), (88, 4))
        for file in ("settings.json", "settings.darwin-arm64.json", "settings.linux-amd64.json"):
            settings = plan_shards.load_settings(HERE / file)
            packages = {row["importPath"] for row in settings["heavyPackages"]}
            self.assertLessEqual(set(linux_only.GO), packages)
        native = {"TestAgentSearchExactNameSweepPartsCoverEveryFamily",
                  "TestRustProviderInterruptedStream", "TestGoFileMatchesDefaultBuild",
                  "TestReview308FrameworkSeededClosureKeepsComposedRoute",
                  "TestReview308MiddlewareClosureAsyncAndEscapeStayConservative",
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

    def test_non_heavy_policy_and_compiled_collisions(self):
        packages = set(portable_go.OTHER) | set(portable_go.LINUX_WINDOWS)
        agent = portable_go.MODULE + "internal/agentsetup"
        for goos in ("linux", "darwin", "windows"):
            required, excluded = other_selection.reviewed(goos, packages)
            self.assertEqual(len(required | excluded), 77)
            self.assertEqual((agent, "TestSubagentHookProgram") in required, goos == "linux")
            self.assertEqual((agent, "TestMergeSubagentHookIntoEmptySettings") in required,
                             goos != "darwin")
            fresh = {(agent, "TestSubagentHookProgramNew"), (agent, "FuzzNew"), (agent, "ExampleNew")}
            roots = required | excluded | fresh
            args = other_selection.skip_argument(roots, required, excluded)
            self.assertEqual(bool(args), goos != "linux")
            with self.assertRaisesRegex(ValueError, "missing reviewed"):
                other_selection.skip_argument(fresh, required, excluded)
            with self.assertRaisesRegex(ValueError, "missing reviewed"):
                other_selection.reviewed(goos, packages - {agent})
            if args:
                pattern = args[0].removeprefix("-skip=")
                self.assertEqual({k for k in roots if plan_shards.run_regex_selects(pattern, k[1])}, excluded)
                with self.assertRaisesRegex(ValueError, "unreviewed"):
                    other_selection.skip_argument(roots | {("another", "TestSubagentHookProgram")},
                                                  required, excluded)

    def test_non_heavy_listing_and_events_must_reconcile(self):
        package = "example/other"

        def event(action, name=None):
            return {"Package": package, "Action": action, "Test": name}

        listing = [event("start"), dict(event("output"), Output="TestOther\n"),
                   dict(event("output"), Output="TestNew\n"), event("pass")]
        roots = other_selection.listed_roots(listing, [package])
        self.assertEqual(roots, {(package, "TestOther"), (package, "TestNew")})
        for bad in (listing[:-1], listing + listing[1:2], listing + [event("fail")]):
            with self.assertRaises(ValueError):
                other_selection.listed_roots(bad, [package])
        assigned = {(package, "TestOther")}
        excluded = roots - assigned
        run = [event("run", "TestOther"), event("pass", "TestOther")]
        other_selection.verify(run, assigned, excluded, roots)
        for bad in ([], run * 2, run[:1], run + [event("skip", "TestOther/child")],
                    run + [event("run", "TestNew")], [run[0], event("skip", "TestOther")]):
            with self.assertRaises(ValueError):
                other_selection.verify(bad, assigned, excluded, roots)

    def test_non_heavy_aggregate_requires_its_listing_and_exact_selection(self):
        fixture = test_verify_results.VerifyResultsTests()
        package = "example/other"
        required = {(package, "TestOther")}
        excluded = {(package, "TestPortable")}
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(
                other_selection, "reviewed", return_value=(required, excluded)):
            args, report, _, _, other = fixture.make_fixture(Path(tmp))
            listing = other / "other-list.jsonl"
            test_verify_results.write_jsonl(listing, [
                dict(Package=package, Action="start"),
                dict(Package=package, Action="output", Output="TestOther\n"),
                dict(Package=package, Action="output", Output="TestPortable\n"),
                dict(Package=package, Action="pass"),
                dict(Package="example/no-tests", Action="start"),
                dict(Package="example/no-tests", Action="skip"),
            ])
            path = other / "other-metadata.json"
            data = json.loads(path.read_text())
            data.update(listExitCode=0, skipArguments=["-skip=^(TestPortable)$"])
            test_verify_results.write_json(path, data)
            self.assertEqual(fixture.run_verifier(args), 0, report.read_text() if report.exists() else "")
            for changes in (dict(listExitCode=1), dict(skipArguments=[])):
                test_verify_results.write_json(path, dict(data, **changes))
                self.assertEqual(fixture.run_verifier(args), 1)
            test_verify_results.write_json(path, data)
            listing.unlink()
            self.assertNotEqual(fixture.run_verifier(args), 0)

    def test_discovery_keeps_unknown_methods_and_refuses_stale_or_duplicate_ids(self):
        old, new = (mock.Mock() for _ in range(2))
        old.id.return_value, new.id.return_value = "suite.case", "suite.case_new"
        for host in ("linux", "darwin", "win32"):
            self.assertEqual(run_suites.select([old, new], ["suite.case"], host),
                             [old, new] if host == "linux" else [new])
            for tests, names in (([new], ["suite.case"]), ([old, old], []), ([old], ["suite.case"] * 2)):
                with self.assertRaises(ValueError):
                    run_suites.select(tests, names, host)

    def test_gate_selects_the_expected_methods_on_each_host(self):
        def suite(names):
            tests = unittest.TestSuite()
            for name in names:
                test = unittest.FunctionTestCase(lambda: None)
                test.id = lambda name=name: name
                tests.addTest(test)
            return tests

        loader = mock.Mock(errors=[])
        loader.discover.return_value = suite((*linux_only.HARNESS, "new.harness"))
        with mock.patch("builtins.print"), mock.patch.object(run_suites.importlib, "import_module") as load:
            for host in ("win32", "darwin", "linux"):
                for new in ((), ("new.helper",)):
                    with self.subTest(host=host, new=new):
                        load.reset_mock()
                        loader.loadTestsFromModule.return_value = suite((*linux_only.EVIDENCE, *new))
                        selected, reviewed = run_suites.platform_suite(loader, host)
                        expected = ["new.harness"]
                        if host == "win32":
                            load.assert_not_called()
                            self.assertEqual(reviewed, linux_only.HARNESS)
                        else:
                            load.assert_called_once_with("graph-evidence_test")
                            self.assertEqual(reviewed, linux_only.HARNESS + linux_only.EVIDENCE)
                            expected.extend(new)
                        if host == "linux":
                            expected.extend(reviewed)
                        self.assertCountEqual([test.id() for test in selected], expected)

            loader.loadTestsFromModule.return_value = suite((*linux_only.EVIDENCE, "new.harness"))
            with self.assertRaisesRegex(ValueError, "duplicate test ID"):
                run_suites.platform_suite(loader, "darwin")
            loader.loadTestsFromModule.return_value = suite(linux_only.EVIDENCE[1:])
            with self.assertRaisesRegex(ValueError, "missing Linux-only"):
                run_suites.platform_suite(loader, "darwin")
            loader.discover.return_value = suite(linux_only.HARNESS)
            with self.assertRaisesRegex(ValueError, "empty native harness"):
                run_suites.platform_suite(loader, "darwin")
            with self.assertRaisesRegex(ValueError, "unsupported"):
                run_suites.platform_suite(loader, "unknown")
