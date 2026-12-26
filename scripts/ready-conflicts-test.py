#!/usr/bin/env python3
"""Run the scheduled diagnostic against local API replies, with no credentials."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/ready-conflicts.yml"
HEAD = "a" * 40
BASE = "b" * 40
PR = dict(number=7, isDraft=False, isCrossRepository=False, mergeable="CONFLICTING",
          headRefOid=HEAD, baseRefOid=BASE)
CURRENT = dict(state="open", draft=False, mergeable=False,
               head=dict(sha=HEAD, repo=dict(id=1)), base=dict(sha=BASE, repo=dict(id=1)))

# Use the workflow's real filters. Refuse any unexpected API call.
FAKE_GH = r"""#!/bin/bash
set -eu
[[ $1 == api ]] || exit 2
case "$2" in
  graphql)
    [[ $3 == --paginate && "$*" == *'states: OPEN'* ]] || exit 2
    jq -r "${!#}" list.json ;;
  -X)
    [[ $3 == GET && $4 == "repos/owner/repo/commits/$HEAD_SHA/check-runs" &&
       $6 == 'check_name=Merge conflict observed on PR #7' ]] || exit 2
    jq -r "${!#}" checks.json ;;
  repos/owner/repo/pulls/7)
    jq -r "${!#}" current.json ;;
  --silent)
    [[ $3 == -X && $4 == POST && $5 == repos/owner/repo/check-runs ]] || exit 2
    printf '%s\n' "$@" >> posted ;;
  *) exit 2 ;;
esac
"""


class ReadyConflictTest(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        self.step, = self.workflow["jobs"]["diagnose"]["steps"]

    def test_only_the_schedule_can_publish_and_it_runs_no_checkout(self):
        # PyYAML's default schema parses the key "on" as True.
        self.assertEqual(list(self.workflow[True]), ["schedule"])
        self.assertEqual(self.workflow["permissions"], {"pull-requests": "read", "checks": "write"})
        self.assertEqual(list(self.workflow["jobs"]), ["diagnose"])
        self.assertEqual(self.step["env"], {"GH_TOKEN": "${{ github.token }}"})
        self.assertNotIn("uses", self.step)
        self.assertNotIn("${{", self.step["run"])

    def simulate(self, candidates=(PR,), current=CURRENT, checks=()):
        with tempfile.TemporaryDirectory() as directory:
            tmp = Path(directory)
            for tool in ("cat", "jq"):
                (tmp / tool).symlink_to(shutil.which(tool))
            (tmp / "gh").write_text(FAKE_GH)
            (tmp / "gh").chmod(0o700)
            replies = {"list": {"data": {"repository": {"pullRequests": {"nodes": candidates}}}},
                       "current": current, "checks": {"check_runs": checks}}
            for key, data in replies.items():
                (tmp / f"{key}.json").write_text(json.dumps(data))
            env = dict(PATH=directory, HOME=directory, HEAD_SHA=HEAD, GITHUB_REPOSITORY="owner/repo",
                       GITHUB_REPOSITORY_OWNER="owner", GITHUB_SERVER_URL="https://example.invalid")
            subprocess.run(["/bin/bash", "-e", "-c", self.step["run"]], check=True, cwd=tmp, env=env)
            return (tmp / "posted").read_text().splitlines() if (tmp / "posted").exists() else []

    def test_only_a_ready_conflicting_head_gets_one_distinct_notice(self):
        others = [dict(PR, number=8, **change) for change in (
            dict(isDraft=True), dict(isCrossRepository=True), dict(mergeable="UNKNOWN"),
            dict(mergeable="MERGEABLE"), dict(isDraft=None))]
        result = self.simulate([*others, PR])
        self.assertEqual(result.count("POST"), 1)
        self.assertIn("name=Merge conflict observed on PR #7", result)
        self.assertIn("head_sha=" + HEAD, result)
        self.assertIn("conclusion=neutral", result)
        self.assertIn("details_url=https://example.invalid/owner/repo/pull/7", result)
        self.assertEqual(self.simulate(others), [])
        self.assertEqual(self.simulate(checks=[dict(id=3, app=dict(slug="github-actions"))]), [])

    def test_recheck_rejects_stale_or_ineligible_results(self):
        for change in (dict(state="closed"), dict(draft=True), dict(mergeable=None), dict(mergeable=True),
                       dict(head=dict(sha=HEAD, repo=dict(id=2))), dict(head=dict(sha=HEAD, repo=None)),
                       dict(head=dict(sha="c" * 40, repo=dict(id=1))),
                       dict(base=dict(sha="d" * 40, repo=dict(id=1)))):
            with self.subTest(change=change):
                self.assertEqual(self.simulate(current=dict(CURRENT, **change)), [])


if __name__ == "__main__":
    unittest.main()
