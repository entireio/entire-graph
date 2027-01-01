#!/usr/bin/env python3
"""Check readiness and cancellation across the pull request workflows."""
from pathlib import Path
import re
import unittest

import yaml


WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"
PR_EVENTS = {"opened", "synchronize", "reopened", "ready_for_review", "converted_to_draft"}
PR_WORKFLOWS = {
    "bench-memory-deps", "bench-memory-guards", "bench-memory-kit", "brain-seam",
    "changelog", "lazy-fetch-git-matrix", "merge-base-compare", "merge-conflict",
    "merge-conflict-script", "release", "release-scoping", "risk-gate", "scorecard",
    "security", "semantic-diff", "test",
}


class ReadyCITest(unittest.TestCase):
    def test_pull_request_workflows(self):
        found = set()
        for path in sorted(WORKFLOWS.iterdir()):
            if path.suffix not in (".yml", ".yaml"):
                continue
            workflow = yaml.safe_load(path.read_text(encoding="utf-8"))
            # PyYAML reads the unquoted key 'on' as True.
            events = workflow.get("on", workflow.get(True))
            with self.subTest(workflow=path.name):
                self.assertNotIn("pull_request_target", events)
                if "pull_request" not in events:
                    continue
                found.add(path.stem)
                trigger = events["pull_request"]
                self.check_concurrency(path.stem, workflow["concurrency"], len(events) == 1)
                if path.stem == "merge-base-compare":
                    # Every head needs a comparison. Changing draft status
                    # must neither cancel a running one nor repeat it.
                    self.assertEqual(set(trigger), {"types"})
                    self.assertCountEqual(trigger["types"], ["opened", "synchronize", "reopened"])
                    self.check_draft_comparison(workflow["jobs"])
                    continue
                self.assertLessEqual(PR_EVENTS, set(trigger["types"]))
                for key, job in workflow["jobs"].items():
                    with self.subTest(job=key):
                        self.check_guard(job)
        self.assertLessEqual(PR_WORKFLOWS, found)

    def check_draft_comparison(self, jobs):
        # Drafts need the entire comparison, including a failing report if a
        # build or shard failed. Only cancellation should suppress the report.
        self.assertEqual(set(jobs), {"build", "tool", "compare", "report"})
        for key in ("build", "tool", "compare"):
            self.assertNotIn("if", jobs[key])
        self.assertCountEqual(jobs["compare"]["needs"], ["build", "tool"])
        self.assertEqual(jobs["report"]["needs"], "compare")
        self.assertEqual(jobs["report"]["if"], "${{ !cancelled() }}")

    def check_concurrency(self, name, concurrency, pr_only):
        # Groups must survive both a head change and a conversion to draft.
        if name == "release":
            # PR updates cancel by ref. Tag pushes and dispatches serialize
            # together. A main push must never replace a pending main run.
            group = (
                "${{ github.event_name == 'pull_request' && format('pr-release-{0}', github.ref_name) ||\n"
                "    github.ref_type == 'tag' && format('release-{0}', github.ref_name) ||\n"
                "    format('branch-release-{0}', github.run_id) }}"
            )
        elif pr_only:
            group = name + "-${{ github.event.pull_request.number }}"
        elif name == "merge-conflict":
            # Direct events and the reusable update check need separate groups.
            group = ("merge-conflict-${{ github.event.pull_request.number || github.sha }}"
                     "${{ inputs.check_update && '-update' || '' }}")
        else:
            group = name + "-${{ github.event.pull_request.number || github.run_id }}"
        self.assertEqual(concurrency["group"], group)
        self.assertEqual(concurrency["cancel-in-progress"],
                         True if pr_only else "${{ github.event_name == 'pull_request' }}")

    def check_guard(self, job):
        condition = str(job.get("if", "")).removeprefix("${{").removesuffix("}}").strip()
        # Jobs with ordinary dependencies inherit the implicit success() guard.
        # A status function can override it and run after a skipped dependency.
        if job.get("needs") and not re.search(r"\b(always|success|failure|cancelled)\s*\(", condition, re.I):
            return
        # Allow the fork exception only as a separate, parenthesized conjunct.
        condition = condition.replace(
            "(github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository)",
            "same_repository",
        )
        self.assertNotIn("||", condition)
        self.assertIn("!github.event.pull_request.draft", condition.split(" && "))


if __name__ == "__main__":
    unittest.main()
