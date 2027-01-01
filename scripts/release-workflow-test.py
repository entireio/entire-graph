"""Check the event, archive and publication contracts in the parsed workflow."""
from pathlib import Path
import unittest

import yaml


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release.yml"
RELEASE = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
JOBS = RELEASE["jobs"]


class ReleaseWorkflowTests(unittest.TestCase):
    def test_events_and_draft_gate(self):
        # PyYAML reads the unquoted key "on" as True.
        events = RELEASE[True]
        self.assertEqual(set(events), {"workflow_dispatch", "pull_request", "push"})
        self.assertIsNone(events["workflow_dispatch"])
        self.assertEqual(events["push"], {"branches": ["main"], "tags": ["v*"]})
        self.assertEqual(events["pull_request"], {
            "types": ["opened", "synchronize", "reopened", "ready_for_review", "converted_to_draft"],
            "paths": [
                ".github/workflows/release.yml", "scripts/release.sh", "scripts/release-smoke.sh",
                "scripts/release-distro-smoke.sh", "scripts/release-glibc.sh", "scripts/release-glibc-test.sh",
                "scripts/check-action-pins.py", "scripts/check-action-pins-test.py",
                "scripts/release-workflow-test.py", "scripts/graph-core.py", "rust/graph-core/Cargo.*",
                "rust/graph-core/build.rs", "internal/sem/rust_engine*.go", "scripts/changelog-section.sh",
                "NOTICES",
            ],
        })
        for name in ("pins", "build"):
            self.assertEqual(JOBS[name]["if"], "${{ !github.event.pull_request.draft }}")
        self.assertEqual(RELEASE["concurrency"]["cancel-in-progress"],
                         "${{ github.event_name == 'pull_request' }}")

    def test_pr_linux_only_and_full_push_and_dispatch(self):
        build, smoke = JOBS["build"], JOBS["smoke"]
        self.assertEqual(smoke["strategy"], build["strategy"])
        self.assertEqual(smoke["runs-on"], build["runs-on"])
        self.assertEqual(" ".join(build["runs-on"].split()), (
            "${{ matrix.goos == 'windows' && 'windows-2025' || "
            "matrix.goos == 'darwin' && (matrix.goarch == 'arm64' && 'macos-15' || 'macos-15-intel') || "
            "matrix.goarch == 'arm64' && 'ubuntu-24.04-arm' || 'ubuntu-24.04' }}"
        ))
        self.assertNotIn("container", smoke)
        self.assertEqual(build["container"], "${{ matrix.container }}")
        matrix = build["strategy"]["matrix"]
        # Pin both branches of the expression. An unmatched include can add
        # a target even when its OS isn't in the selected axis.
        self.assertEqual(matrix["goos"], (
            "${{ fromJSON(github.event_name == 'pull_request' && "
            """'["linux"]' || '["linux","darwin","windows"]') }}"""
        ))
        self.assertEqual(matrix["goarch"], ["amd64", "arm64"])
        self.assertEqual(matrix["exclude"], [{"goos": "windows", "goarch": "arm64"}])
        linux, = matrix["include"]
        self.assertEqual(set(linux), {"goos", "container"})
        self.assertEqual(linux["goos"], "linux")
        self.assertTrue(linux["container"].startswith("rockylinux:8@sha256:"))
        self.assertEqual(JOBS["distros"]["strategy"]["matrix"], {
            "goarch": matrix["goarch"],
            "image": ["rockylinux:8-minimal", "rockylinux:9-minimal", "debian:12-slim", "ubuntu:22.04"],
        })

    def test_only_tag_push_or_tag_dispatch_can_publish_after_verification(self):
        self.assertEqual(RELEASE["permissions"], {"contents": "read"})
        self.assertEqual(set(JOBS), {"pins", "build", "smoke", "distros", "publish"})
        for name, job in JOBS.items():
            if name != "publish":
                self.assertNotIn("permissions", job)
            if name in ("smoke", "distros"):
                self.assertEqual(job["needs"], "build")
                self.assertNotIn("if", job)
            if name in ("build", "smoke", "distros"):
                self.assertIs(job["strategy"]["fail-fast"], False)
            self.assertNotIn("continue-on-error", job)
            for step in job["steps"]:
                self.assertNotIn("continue-on-error", step)
        publish = JOBS["publish"]
        self.assertEqual(publish["if"], "startsWith(github.ref, 'refs/tags/')")
        self.assertCountEqual(publish["needs"], ["pins", "build", "smoke", "distros"])
        self.assertEqual(publish["permissions"], {
            "contents": "write", "id-token": "write", "attestations": "write",
        })


if __name__ == "__main__":
    unittest.main()
