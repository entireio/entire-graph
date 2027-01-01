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
