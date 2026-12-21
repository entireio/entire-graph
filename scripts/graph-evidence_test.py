"""Offline checks for the local Graph review helper."""

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("evidence", Path(__file__).with_name("graph-evidence.py"))
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)

BASE, HEAD = "a" * 40, "b" * 40
REPORT = dict(base=BASE, head=HEAD, producer_version="dev",
              files=[dict(path="a.go", changes=[dict(type="removed", name="Foo", kind="function")]),
                     dict(path="b.md", changes=None)],
              warnings=[dict(code="E_PARSE_ERROR", file_path="bad.sql")])


class EvidenceTests(unittest.TestCase):
    def test_replace_only_owned_record(self):
        body = "Keep this.\nAnd this."
        text = helper.preview(body, REPORT)
        self.assertEqual(helper.preview(text, REPORT), text)
        updated = helper.preview(text, dict(REPORT, head="c" * 40))
        prefix, record = helper.split_evidence(updated)
        self.assertEqual(prefix, body + "\n")
        self.assertEqual(record["head"], "c" * 40)
        self.assertEqual(record["file_count"], 2)
        self.assertEqual(record["entity_count"], 1)
        self.assertEqual(record["changes_by_type"], {"removed": 1})
        self.assertEqual(record["warnings"], {"E_PARSE_ERROR": 1})
        self.assertEqual(record["examples"][0]["name"], "Foo")

    def test_limits_and_bad_input(self):
        text = helper.preview("ö" * 1000, dict(REPORT, files=REPORT["files"] * 100))
        self.assertLessEqual(len(text.encode()), helper.LIMIT)
        record = helper.split_evidence(text)[1]
        self.assertEqual(record["entity_count"], 100)
        self.assertNotIn("files", record)
        for body in ("ö" * 2100, text + "\ntrailing prose", text + text, helper.FORMAT,
                     helper.LABEL + "\n{}", helper.LABEL + "\n["):
            with self.subTest(body=body[:20]), self.assertRaises(ValueError):
                helper.preview(body, REPORT)

    def test_refuse_rich_or_shared_trail(self):
        block = dict(type="paragraph", content=[dict(type="text", text="one", marks=["bold"])])
        trail = dict(intent="one", bodyDocument=dict(content_json=dict(content=[block])))
        with self.assertRaises(ValueError):
            helper.plain_text(trail)
        with self.assertRaises(ValueError):
            helper.get_change(dict(status="open", changes=[{}, {}]), {}, 388)

    def test_conditional_update(self):
        with patch.object(subprocess, "run") as call:
            with self.assertRaises(ValueError):
                helper.api("trail", intent="new")
            call.assert_not_called()
            call.return_value = subprocess.CompletedProcess(
                [], 0, json.dumps({"detail": "Trail changed"}), "HTTP/2.0 412 Precondition Failed")
            with self.assertRaisesRegex(ValueError, "Trail changed"):
                helper.api("trail", intent="first\nsecond", etag='W/"1"')
            self.assertEqual(json.loads(call.call_args.kwargs["input"])["intent"], "first\n\nsecond")
            self.assertIn('If-Match: W/"1"', call.call_args.args[0])

    def test_markdown_safety(self):
        for body in ("Keep *literal* markers.", "`code`", "# Heading", "- item",
                     "1. item", "_word_", "[x](url)", "first\n\nlast", "last\n", " indented"):
            with self.subTest(body=body), self.assertRaises(ValueError):
                helper.preview(body, REPORT)
        symbol = dict(name="__*literal*__", kind="function", type="added")
        report = dict(REPORT, files=[dict(path="`code`", changes=[symbol])])
        text = helper.preview("Keep this.", report)
        self.assertNotIn("*literal*", text)
        self.assertEqual(helper.split_evidence(text)[1]["examples"][0]["name"], symbol["name"])

    def test_show_review_preserves_rationale_and_checks_run_identity(self):
        text = helper.preview("", REPORT)
        reading = dict(run_id="r", head_sha=HEAD, rationale="Graph unavailable. Git-only review.")
        agent = dict(agent=dict(name="Semantic Diff (Graph)"), reading=reading,
                     latest_run=dict(id="r", head_sha=HEAD, status="succeeded"))
        with patch("builtins.print") as output:
            helper.show_review(dict(agents=[agent]), text, BASE, HEAD)
            output.assert_called_with("Semantic Diff rationale", reading["rationale"])
            for change in (dict(run_id="other"), dict(head_sha=BASE)):
                with self.subTest(change=change), self.assertRaises(ValueError):
                    helper.show_review(dict(agents=[dict(agent, reading={**reading, **change})]),
                                       text, BASE, HEAD)


class PublishTests(unittest.TestCase):
    def setUp(self):
        def mock(obj, name, **kwargs):
            manager = patch.object(obj, name, **kwargs)
            self.addCleanup(manager.stop)
            return manager.start()

        self.pr = dict(headRefOid=HEAD, baseRefOid=BASE, isDraft=False)
        self.pull = mock(helper, "pull_request", return_value=self.pr)
        self.git = mock(helper, "run", side_effect=[BASE, json.dumps(REPORT)])
        mock(helper, "get_change", return_value={})
        mock(sys, "argv", new=["script", "388", "2668", "--apply"])
        mock(helper, "print", create=True)
        self.trail = dict(id="trail", intent="")
        self.api = mock(helper, "api", side_effect=self.request)

    def request(self, path, intent=None, etag=None):
        if intent is not None:
            self.assertEqual(etag, "version1")
            self.trail.update(intent=intent, bodyDocument=dict(content_json=dict(content=[
                dict(type="paragraph", content=[dict(type="text", text=line)])
                for line in intent.splitlines()])))
        return self.trail, "version1"

    def test_apply_and_read_back(self):
        helper.main()
        self.assertEqual(self.api.call_count, 3)
        self.assertEqual(helper.split_evidence(self.trail["intent"])[1]["head"], HEAD)

    def test_pre_push_uses_committed_tip(self):
        sys.argv.append("--before-push")
        tip = "c" * 40
        self.git.side_effect = [tip, HEAD, BASE, json.dumps(dict(REPORT, head=tip))]
        helper.main()
        self.assertEqual(helper.split_evidence(self.trail["intent"])[1]["head"], tip)

    def test_refuse_non_fast_forward(self):
        sys.argv.append("--before-push")
        self.git.side_effect = ["c" * 40, BASE]
        with self.assertRaisesRegex(ValueError, "fast-forward"):
            helper.main()
        self.assertEqual(self.api.call_count, 1)

    def test_refuse_moved_pr(self):
        self.pull.side_effect = [self.pr, dict(self.pr, headRefOid="c" * 40)]
        with self.assertRaisesRegex(ValueError, "PR moved"):
            helper.main()
        self.assertEqual(self.api.call_count, 1)

    def test_refuse_wrong_read_back(self):
        self.api.side_effect = None
        self.api.return_value = self.trail, "version1"
        with self.assertRaisesRegex(ValueError, "Cannot verify"):
            helper.main()


if __name__ == "__main__":
    unittest.main()
