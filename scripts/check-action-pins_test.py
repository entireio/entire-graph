#!/usr/bin/env python3
"""Tests for check-action-pins.py, run against temporary repositories."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().with_name("check-action-pins.py")
SHA = "3d3c42e5aac5ba805825da76410c181273ba90b1"


def run(files):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name, text in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        result = subprocess.run(
            [sys.executable, "-B", str(SCRIPT), str(root)], capture_output=True, text=True
        )
        return result.returncode, result.stderr


def workflow(*uses):
    steps = "".join(f"      - uses: {u}\n" for u in uses)
    return f"on: push\njobs:\n  a:\n    runs-on: ubuntu-24.04\n    steps:\n{steps}"


class ActionPinsTest(unittest.TestCase):
    def test_commit_pins_local_actions_and_digest_containers_pass(self):
        code, err = run({
            ".github/workflows/a.yml": workflow(
                f"actions/checkout@{SHA} # v7.0.1",
                f"github/codeql-action/init@{SHA}",
                "./.github/actions/graph-core",
                "docker://alpine@sha256:" + "a" * 64,
            ),
            ".github/actions/x/action.yml": f"runs:\n  using: composite\n  steps:\n    - uses: actions/cache@{SHA}\n",
        })
        self.assertEqual((code, err), (0, ""))

    def test_tag_branch_and_short_sha_fail_with_location(self):
        code, err = run({
            ".github/workflows/a.yml": workflow(
                "actions/checkout@v7.0.1", "actions/setup-go@main", "actions/cache@3d3c42e"
            ),
        })
        self.assertEqual(code, 1)
        self.assertIn(".github/workflows/a.yml:6: actions/checkout@v7.0.1", err)
        self.assertIn(".github/workflows/a.yml:7: actions/setup-go@main", err)
        self.assertIn(".github/workflows/a.yml:8: actions/cache@3d3c42e", err)

    def test_composite_action_and_yaml_extension_are_checked(self):
        code, err = run({
            ".github/actions/x/action.yaml": "runs:\n  using: composite\n  steps:\n    - uses: 'actions/cache@v6'\n",
            ".github/workflows/b.yaml": workflow("docker://alpine:3"),
        })
        self.assertEqual(code, 1)
        self.assertIn("action.yaml:4: actions/cache@v6", err)
        self.assertIn("b.yaml:6: docker://alpine:3", err)

    def test_unpinned_reusable_workflow_call_fails(self):
        text = "on: push\njobs:\n  call:\n    uses: org/repo/.github/workflows/w.yml@v1\n"
        code, err = run({".github/workflows/c.yml": text})
        self.assertEqual(code, 1)
        self.assertIn("c.yml:4: org/repo/.github/workflows/w.yml@v1", err)

    def test_repository_workflows_are_pinned(self):
        result = subprocess.run(
            [sys.executable, "-B", str(SCRIPT)], capture_output=True, text=True
        )
        self.assertEqual((result.returncode, result.stderr), (0, ""))


if __name__ == "__main__":
    unittest.main()
