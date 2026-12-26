import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent))

import native_shadow as shadow  # noqa: E402
import targets  # noqa: E402
import test_verify_results as fixtures  # noqa: E402
import workflow_yaml  # noqa: E402


class ShadowTests(unittest.TestCase):
    def test_workflow_samples_the_same_native_artifacts_outside_the_required_checks(self):
        jobs = workflow_yaml.load((HERE.parents[3] / ".github/workflows/test.yml").read_text())["jobs"]
        for os_name, target in (("macos", targets.DARWIN_ARM64), ("windows", targets.WINDOWS_AMD64)):
            job = jobs[f"{os_name}-shadow"]
            self.assertEqual(job["name"], f"native shadow ({os_name})")
            self.assertEqual(job["needs"], jobs[f"{os_name}-test-shards"]["needs"])
            self.assertEqual(job["runs-on"], f"{os_name}-latest")
            self.assertIn("native-shadow", job["if"])
            self.assertIn("workflow_dispatch", job["if"])
            self.assertNotIn(f"{os_name}-shadow", jobs[f"{os_name}-test"]["needs"])
            downloads = [step["with"]["name"] for step in job["steps"]
                         if step.get("uses", "").startswith("actions/download-artifact@")]
            self.assertEqual(downloads, [f"{os_name}-test-bundle", f"{os_name}-core"])
            self.assertIn(f"native_shadow.py --target {target.name}", job["steps"][-2]["run"])
            self.assertEqual(job["steps"][-1]["with"]["name"], f"{os_name}-shadow")

    def test_missing_root_or_package_fails(self):
        with self.assertRaisesRegex(ValueError, "package list"):
            shadow.select([], targets.WINDOWS_AMD64)
        inventories = [{"packageDirectoryRelative": directory, "roots": []} for directory in shadow.COMMON]
        with self.assertRaisesRegex(ValueError, "missing shadow roots"):
            shadow.select(inventories, targets.DARWIN_ARM64)

    def exercise(self, target, *, omit_event=False, exit_code=0):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ):
            root = Path(tmp)
            _, _, bundle, shards, _ = fixtures.VerifyResultsTests().make_fixture(root, target)
            original = (bundle / "plan.json").read_bytes()
            core = root / ("standalone-graph" if target.posix else "standalone-graph.exe")
            core.touch()
            output = root / "shadow"
            # Use the fixture's first shard as the selected set and replay its
            # process evidence. Both shards' roots must still be in -test.list.
            source = shards / f"{target.goos}-test-shard-0"
            evidence = json.loads((source / "shard-metadata.json").read_text())
            events = (source / "shard-events.jsonl").read_text().splitlines()
            names = {json.loads(line)["Test"] for line in events if json.loads(line)["Action"] == "run"}

            def replay(argv):
                args = shadow.run_shard.parse_args(argv)
                self.assertEqual(args.target, target.name)
                self.assertEqual(os.environ["ENTIRE_GRAPH_RUST_BINARY"], str(core.resolve()))
                self.assertNotEqual(args.bundle, bundle)
                self.assertTrue((args.bundle / "binaries").is_dir())
                evidence.update(shardCount=1, planSha256=shadow.run_shard.sha256_file(args.bundle / "plan.json"))
                fixtures.write_json(output / "shard-metadata.json", evidence)
                (output / "shard-events.jsonl").write_text("\n".join(events[2:] if omit_event else events))
                return exit_code

            with mock.patch.object(shadow, "COMMON", {"heavy": names}), \
                    mock.patch.object(shadow.run_shard, "main", side_effect=replay):
                result = shadow.run(bundle, root, output, target, "b" * 40)
            self.assertEqual((bundle / "plan.json").read_bytes(), original)
            deferred = json.loads((output / "deferred.json").read_text())["example/heavy"]
            self.assertEqual(set(deferred), {"TestA", "ExampleB", "FuzzC"} - names)
            return result

    def test_verifies_selected_events_and_complete_binary_on_both_targets(self):
        for name in shadow.NATIVE:
            target = targets.resolve(name)
            with self.subTest(target=target):
                self.assertEqual(self.exercise(target), 0)

    def test_missing_event_fails_even_when_process_passes(self):
        with self.assertRaisesRegex(ValueError, "invalid shadow evidence"):
            self.exercise(targets.DARWIN_ARM64, omit_event=True)

    def test_failed_process_propagates(self):
        self.assertEqual(self.exercise(targets.WINDOWS_AMD64, exit_code=7), 7)
