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

import native
import other_selection
import plan_shards
import run_suites
import targets
import test_plan_shards
import test_verify_results
import verify_results


class PlatformSelectionTests(unittest.TestCase):
    def test_settings_include_native_packages(self):
        for file in ("settings.json", "settings.darwin-arm64.json", "settings.linux-amd64.json"):
            settings = plan_shards.load_settings(HERE / file)
            self.assertEqual({row["importPath"] for row in settings["heavyPackages"]}, native.HEAVY)

    def test_unknown_go_roots_are_linux_only(self):
        for target in targets.TARGETS.values():
            package = native.MODULE + "internal/sem"
            binary = "package" + target.binary_suffix
            settings = test_plan_shards.settings(package, binary)
            settings["target"] = target.name
            names = {n for p, n in native.BOTH if p == package}
            if target.goos != "linux":
                names.update(n for p, n in native.native(target.goos) if p == package)
            kinds = {**dict.fromkeys(names, "Test"), "TestNew": "Test", "FuzzNew": "Fuzz", "ExampleNew": "Example"}
            inventory = test_plan_shards.normalized_inventory(
                package, binary, [{"name": k, "kind": v} for k, v in kinds.items()])
            inventory["targetEnvironment"] = target.environment
            plan = plan_shards.create_plan([inventory], settings, {}, {})
            failures = []
            assigned, _, listings = verify_results.validate_plan(plan, [inventory], failures, target)
            self.assertEqual(failures, [])
            self.assertEqual(listings[package], kinds)
            expected = kinds if target.goos == "linux" else names
            self.assertCountEqual(assigned, [(package, name) for name in expected])
            if target.goos != "linux":
                inventory["roots"][0]["name"] += "Renamed"
                with self.assertRaisesRegex(ValueError, "missing native"):
                    plan_shards.create_plan([inventory], settings, {}, {})
                verify_results.validate_plan(plan, [inventory], failures, target)
                self.assertTrue(failures)

    def test_omitted_roots_need_a_linux_pass(self):
        native.require_coverage({"pkg::TestNew"}, ["pkg::TestNew"])
        for name in ("pkg::TestHostOnly", "suite.host_only"):
            with self.assertRaisesRegex(ValueError, "no Linux pass"):
                native.require_coverage({name}, [])

    def test_non_heavy_policy_and_collisions(self):
        for goos in ("windows", "darwin"):
            required = {(p, n) for p, n in native.native(goos) if p not in native.HEAVY}
            roots = required | {("pkg", "TestNew")}
            selected, excluded = other_selection.reviewed(goos, set(), roots)
            self.assertEqual(excluded, {("pkg", "TestNew")})
            self.assertEqual(selected, required)
            with self.assertRaisesRegex(ValueError, "missing reviewed"):
                other_selection.reviewed(goos, set(), set())
            with self.assertRaisesRegex(ValueError, "unreviewed"):
                other_selection.run_argument(roots | {("another", next(iter(required))[1])}, required)

    def test_non_heavy_listing_and_events_must_reconcile(self):
        package = "example/other"

        def event(action, name=None):
            return {"Package": package, "Action": action, "Test": name}

        listing = {"otherRoots": {package: ["TestOther", "TestNew"]}}
        roots = other_selection.inventory_roots(listing, [package])
        self.assertEqual(roots, {(package, "TestOther"), (package, "TestNew")})
        for bad in ({}, {package: ["TestNew", "TestNew"]}, {package: "TestNew"}):
            with self.assertRaises(ValueError):
                other_selection.inventory_roots({"otherRoots": bad}, [package])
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
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(native, "MODULE", "example/other"), mock.patch.object(
                other_selection, "reviewed", return_value=(required, excluded)):
            args, report, bundle, _, other = fixture.make_fixture(Path(tmp))
            inventory = bundle / "package-inventory.json"
            packages = json.loads(inventory.read_text())
            packages["otherRoots"] = {package: ["TestOther", "TestPortable"], "example/no-tests": []}
            test_verify_results.write_json(inventory, packages)
            path = other / "other-metadata.json"
            data = json.loads(path.read_text())
            data.update(packageInventorySha256=plan_shards.sha256_file(inventory),
                        runArguments=["-run=^(TestOther)$"])
            test_verify_results.write_json(path, data)
            self.assertEqual(fixture.run_verifier(args), 0)
            test_verify_results.write_json(path, dict(data, runArguments=[]))
            self.assertEqual(fixture.run_verifier(args), 1)
            self.assertIn("selection differs", report.read_text())
            del packages["otherRoots"]
            test_verify_results.write_json(inventory, packages)
            data.update(packageInventorySha256=plan_shards.sha256_file(inventory))
            test_verify_results.write_json(path, data)
            self.assertNotEqual(fixture.run_verifier(args), 0)
            self.assertIn("source inventory", report.read_text())

    def test_discovery_selects_only_reviewed_native_methods(self):
        old, new = mock.Mock(), mock.Mock()
        old.id.return_value, new.id.return_value = "suite.case", "suite.new"
        for host in ("linux", "darwin", "win32"):
            self.assertEqual(run_suites.select([old, new], ["suite.case"], host),
                             [old, new] if host == "linux" else [old])
            for tests, names in (([new], ["suite.case"]), ([old, old], []), ([old], ["suite.case"] * 2)):
                with self.assertRaises(ValueError):
                    run_suites.select(tests, names, host)

    def test_host_decisions_need_review(self):
        package = native.MODULE + "internal/cli"
        native.check_platform_roots("windows", {package: ["TestSetupDetectHosts"]})
        for goos in ("windows", "darwin", "linux"):
            with self.subTest(goos=goos), mock.patch.object(native, "LINUX_ONLY", ()):
                with self.assertRaisesRegex(ValueError, "classify"):
                    native.check_platform_roots(goos, {package: ["TestNewHostDecision"]})

    def test_linux_only_requires_a_current_unambiguous_host_decision(self):
        root = ("example/pkg", "TestMode")
        flagged = {root[0]: [root[1]]}
        with mock.patch.object(native, "LINUX_ONLY", (root,)):
            native.check_platform_roots("linux", flagged)
            native.check_platform_roots("windows", {})  # excluded by build tags
            for inventory in ({}, {"example/other": [root[1]]}):
                with self.assertRaisesRegex(ValueError, "stale LINUX_ONLY"):
                    native.check_platform_roots("linux", inventory)
            for group in ("BOTH", "WINDOWS", "MACOS", "OPT_IN"):
                with self.subTest(group=group), mock.patch.object(native, group, (root,)):
                    with self.assertRaisesRegex(ValueError, "conflicting LINUX_ONLY"):
                        native.check_platform_roots("linux", flagged)
        with mock.patch.object(native, "LINUX_ONLY", (root, root)):
            with self.assertRaisesRegex(ValueError, "duplicate LINUX_ONLY"):
                native.check_platform_roots("linux", flagged)

    def test_windows_checks_the_compiled_path_rule_against_the_filesystem(self):
        package = native.MODULE + "internal/cli"
        oracle = "TestTheDotDotRuleMatchesTheFilesystemUnderTheTest"
        table = "TestRealOutputPathFollowsThePlatformsDotDotRule"
        available = {name for pkg, name in native.native("windows") if pkg == package} | {oracle, table}
        self.assertEqual(native.selected("windows", package, available) & {oracle, table}, {oracle})
        self.assertEqual(native.selected("linux", package, available), available)

    def test_native_walks_and_resource_guards_keep_their_host_checks(self):
        cli = native.MODULE + "internal/cli"
        setup = native.MODULE + "internal/agentsetup"
        darwin = {
            (cli, "TestOutsideRouteHopLimitNeverExceedsTheHostPathnameLimit"),
            (cli, "TestOutputPathsResolveDotDotThroughSymlinksLikeTheKernel"),
            (native.MODULE + "cmd/graph-bench", "TestMaxRSSGuardFailsRunEvenWhenViolatingRowIsExcludedFromAggregates"),
        }
        self.assertLessEqual(darwin, native.native("darwin"))
        self.assertTrue(darwin.isdisjoint(native.native("windows")))
        for host in ("darwin", "windows"):
            selected = native.native(host)
            self.assertIn((setup, "TestInitAgentsAliasResolutionMatchesTheKernel"), selected)
            self.assertNotIn((setup, "TestLinkHopLimitStaysAtOrBelowEachHostsOwnLimit"), selected)
            self.assertNotIn((cli, "TestLinkTargetAnchorPinsEveryWindowsRootedSpelling"), selected)

    def test_cross_host_aggregate_requires_matching_passes(self):
        fixture = test_verify_results.VerifyResultsTests()
        write = test_verify_results.write_json
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(native, "HEAVY", {"example/heavy"}):
            for target in (targets.LINUX_AMD64, targets.WINDOWS_AMD64):
                root = Path(tmp) / target.goos
                root.mkdir()
                args, report, bundle, shards, other = fixture.make_fixture(root, target)
                inventory = bundle / "package-inventory.json"
                write(inventory, dict(json.loads(inventory.read_text()),
                                      otherRoots={"example/other": ["TestOther"], "example/no-tests": []}))
                metadata = other / "other-metadata.json"
                write(metadata, dict(json.loads(metadata.read_text()),
                                     packageInventorySha256=plan_shards.sha256_file(inventory)))
                harness = other / "harness.json"
                cases = ["native", "portable"]
                write(harness, {"all": cases, "passed": cases if target.goos == "linux" else cases[:1]})
                if target.goos == "linux":
                    self.assertEqual(fixture.run_verifier(args), 0)
                    reference = report
                    continue
                self.assertEqual(fixture.run_verifier(args), 1)
                self.assertIn("native roots skipped", report.read_text())
                for path in shards.rglob("shard-events.jsonl"):
                    path.write_text(path.read_text().replace('"skip"', '"pass"'))
                self.assertEqual(fixture.run_verifier(args), 1)
                self.assertIn("missing Linux reference", report.read_text())
                args += ["--linux-report", str(reference)]
                self.assertEqual(fixture.run_verifier(args), 0)
                good = json.loads(reference.read_text())
                self.assertIn("example/heavy::ExampleB", good["skipped"])
                self.assertIn("example/other::TestOther", good["coverage"])
                for bad in (dict(good, passed=False), dict(good, coverage=["native"]),
                            dict(good, inventory=dict(good["inventory"], repositorySha="stale")),
                            dict(good, inventory=dict(good["inventory"], targetEnvironment=target.environment))):
                    write(reference, bad)
                    self.assertEqual(fixture.run_verifier(args), 1)
                write(reference, good)
                harness.unlink()
                self.assertEqual(fixture.run_verifier(args), 1)

    def test_native_collision_requires_the_matching_subtest(self):
        pkg, name = native.COLLISION
        roots = {native.COLLISION}
        for host, expected in native.COLLISION_CASE.items():
            events = [dict(Action=action, Package=pkg, Test=name) for action in ("run", "pass")]
            for child in native.COLLISION_CASE.values():
                events.append(dict(Action="pass" if child == expected else "skip", Package=pkg, Test=name + "/" + child))
            other_selection.verify(events, roots, set(), roots, host)
            with self.assertRaises(ValueError):
                other_selection.verify(events[:2], roots, set(), roots, host)

    def test_native_corpus_requires_a_fixture_pass(self):
        fixture = test_verify_results.VerifyResultsTests()
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(native, "CORPUS_SMOKE", ("example/heavy", "TestA")):
            args, report, _, shards, _ = fixture.make_fixture(Path(tmp))
            self.assertEqual(fixture.run_verifier(args), 1)
            self.assertIn("without replaying a fixture", report.read_text())
            for path in shards.rglob("shard-events.jsonl"):
                if "TestA" in path.read_text():
                    with path.open("a") as stream:
                        print(json.dumps(dict(Package="example/heavy", Test="TestA/fixture", Action="pass")), file=stream)
            self.assertEqual(fixture.run_verifier(args), 0)
