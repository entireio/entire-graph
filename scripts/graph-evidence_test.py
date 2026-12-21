"""Offline checks for the local Graph review helper."""

import importlib.util
import json
from pathlib import Path
import subprocess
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

    def test_check_requires_matching_reading(self):
        text = helper.preview("", REPORT)
        reading = dict(run_id="r", head_sha=HEAD, rationale="Graph dev aaaaaaa bbbbbbb")
        agent = dict(agent=dict(name="Semantic Diff (Graph)"), reading=reading,
                     latest_run=dict(id="r", head_sha=HEAD, status="succeeded"))
        with patch("builtins.print"):
            helper.check_review(dict(agents=[agent]), text, BASE, HEAD)
            for change in (dict(run_id="other"), dict(rationale="Git only"), dict(head_sha=BASE),
                           dict(rationale="Graph dev aaaaaaa ccccccc")):
                with self.subTest(change=change), self.assertRaises(ValueError):
                    helper.check_review(dict(agents=[dict(agent, reading={**reading, **change})]),
                                        text, BASE, HEAD)


if __name__ == "__main__":
    unittest.main()
