"""Check the event, archive and publication contracts in the parsed workflow."""
import ast
from itertools import product
import json
from pathlib import Path
import unittest

import yaml


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release.yml"
RELEASE = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
JOBS = RELEASE["jobs"]


def evaluate(expression, **context):
    """Read only the release selectors. Never execute workflow text."""
    source = expression.removeprefix("${{").removesuffix("}}").strip()
    source = source.replace("&&", " and ").replace("||", " or ")

    def read(node):
        match node:
            case ast.Constant(value=str(value)):
                return value
            case ast.Attribute(value=ast.Name(id=name), attr=key):
                return context[name][key]
            case ast.Compare(left=left, ops=[ast.Eq()], comparators=[right]):
                return read(left) == read(right)
            case ast.BoolOp(op=op, values=values):
                for part in values:
                    result = read(part)
                    if bool(result) == isinstance(op, ast.Or):
                        break
                return result
            case ast.Call(func=ast.Name(id="fromJSON"), args=[value], keywords=[]):
                return json.loads(read(value))
            case ast.Call(func=ast.Name(id="format"), args=[pattern, value], keywords=[]):
                return read(pattern).replace("{0}", str(read(value)))
            case ast.Call(func=ast.Name(id="startsWith"), args=[value, prefix], keywords=[]):
                return read(value).startswith(read(prefix))
            case _:
                raise AssertionError(f"Unsupported release expression: {expression}")

    return read(ast.parse(f"({source})", mode="eval").body)


def expand(matrix, github):
    """Expand the axes, then exclude before applying includes to original rows."""
    axes = {k: evaluate(v, github=github) if isinstance(v, str) else v
            for k, v in matrix.items() if k not in ("include", "exclude")}
    rows = [dict(zip(axes, values)) for values in product(*axes.values())]
    rows = [row for row in rows if not any(
        excluded.items() <= row.items() for excluded in matrix.get("exclude", []))]
    extra = []
    for addition in matrix.get("include", []):
        matches = [row for row in rows if all(
            key not in axes or row[key] == value for key, value in addition.items())]
        if not matches:
            extra.append(addition)
        for row in matches:
            row.update(addition)
    return rows + extra


class ReleaseWorkflowTests(unittest.TestCase):
    def test_events_and_draft_gate(self):
        # PyYAML reads the unquoted key "on" as True.
        events = RELEASE.get("on", RELEASE.get(True))
        self.assertEqual(set(events), {"workflow_dispatch", "pull_request", "push"})
        self.assertIsNone(events["workflow_dispatch"])
        self.assertEqual(events["push"], {"branches": ["main"], "tags": ["v*"]})
        pr = events["pull_request"]
        self.assertEqual(set(pr), {"types", "paths"})
        self.assertCountEqual(pr["types"], [
            "opened", "synchronize", "reopened", "ready_for_review", "converted_to_draft",
        ])
        self.assertCountEqual(pr["paths"], {
            ".github/workflows/release.yml", "scripts/release.sh", "scripts/release-smoke.sh",
            "scripts/release-distro-smoke.sh", "scripts/release-glibc.sh", "scripts/release-glibc-test.sh",
            "scripts/check-action-pins.py", "scripts/check-action-pins-test.py",
            "scripts/release-workflow-test.py", "scripts/graph-core.py", "rust/graph-core/Cargo.*",
            "rust/graph-core/build.rs", "internal/sem/rust_engine*.go", "scripts/changelog-section.sh",
            "NOTICES",
        })
        for name in ("pins", "build"):
            self.assertEqual(JOBS[name]["if"], "${{ !github.event.pull_request.draft }}")

    def test_concurrency(self):
        concurrency = RELEASE["concurrency"]

        def group(event, kind, name, run):
            github = dict(event_name=event, ref_type=kind, ref_name=name, run_id=run)
            self.assertEqual(evaluate(concurrency["cancel-in-progress"], github=github),
                             event == "pull_request")
            return evaluate(concurrency["group"], github=github)

        # New commits and draft transitions share the PR's ref.
        pr = group("pull_request", "branch", "42/merge", 1)
        self.assertEqual(pr, group("pull_request", "branch", "42/merge", 2))
        self.assertNotEqual(pr, group("pull_request", "branch", "43/merge", 3))
        tag = group("push", "tag", "v1", 4)
        self.assertEqual(tag, group("workflow_dispatch", "tag", "v1", 5))
        self.assertNotEqual(tag, group("push", "tag", "v2", 6))
        self.assertNotEqual(tag, group("workflow_dispatch", "branch", "v1", 7))
        self.assertNotEqual(group("push", "branch", "main", 8), group("push", "branch", "main", 9))

    def test_pr_linux_only_and_full_push_and_dispatch(self):
        linux = [("linux", "amd64", "ubuntu-24.04"), ("linux", "arm64", "ubuntu-24.04-arm")]
        full = linux + [("darwin", "amd64", "macos-15-intel"), ("darwin", "arm64", "macos-15"),
                        ("windows", "amd64", "windows-2025")]
        images = ["rockylinux:8-minimal", "rockylinux:9-minimal", "debian:12-slim", "ubuntu:22.04"]
        for event, ref, targets, publish in (
            ("pull_request", "refs/pull/42/merge", linux, False),
            ("push", "refs/heads/main", full, False),
            ("push", "refs/tags/v1", full, True),
            ("workflow_dispatch", "refs/heads/v1", full, False),
            ("workflow_dispatch", "refs/tags/v1-nightly.1", full, True),
        ):
            github = dict(event_name=event, ref=ref)
            with self.subTest(event=event, ref=ref):
                self.assertEqual(evaluate(JOBS["publish"]["if"], github=github), publish)
                for name in ("build", "smoke"):
                    job = JOBS[name]
                    actual = []
                    for row in expand(job["strategy"]["matrix"], github):
                        runner = evaluate(job["runs-on"], matrix=row)
                        actual.append((row["goos"], row["goarch"], runner))
                        if name == "build" and row["goos"] == "linux":
                            self.assertTrue(row["container"].startswith("rockylinux:8@sha256:"))
                        elif name == "build":
                            self.assertNotIn("container", row)
                    self.assertCountEqual(actual, targets, name)
                distro = JOBS["distros"]
                self.assertCountEqual(
                    [(row["image"], row["goarch"], evaluate(distro["runs-on"], matrix=row))
                     for row in expand(distro["strategy"]["matrix"], github)],
                    [(image, arch, runner) for image in images for _, arch, runner in linux],
                )
        self.assertNotIn("container", JOBS["smoke"])
        self.assertEqual(JOBS["build"]["container"], "${{ matrix.container }}")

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
