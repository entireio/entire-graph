"""Offline checks for the local Graph review helper."""

from contextlib import redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import call, patch

spec = importlib.util.spec_from_file_location("evidence", Path(__file__).with_name("graph-evidence.py"))
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)

BASE, TARGET, HEAD, TIP = (c * 40 for c in "abcd")
# Keep baseRefOid stale to catch any use of it in place of the live target tip.
PR = json.dumps(dict(state="OPEN", isCrossRepository=False, headRefOid=HEAD,
                     baseRefName="release/next", baseRefOid="e" * 40))


class EvidenceTests(unittest.TestCase):
    def test_read_only_even_when_coverage_is_empty(self):
        report = json.dumps(dict(base=BASE, head=HEAD, files=None,
                                 warnings=[dict(code="W_UNSUPPORTED_FILE", file_path="go.mod")]))
        output = io.StringIO()
        with patch.object(sys, "argv", ["script", "453"]), redirect_stdout(output), \
                patch.object(helper, "run", side_effect=[PR, TARGET, BASE, report]) as run:
            helper.main()
        self.assertEqual(output.getvalue(), report + "\n")
        self.assertEqual(run.call_args_list, [
            call("gh", "pr", "view", "453", "--repo", helper.REPO, "--json",
                 "state,isCrossRepository,headRefOid,baseRefName"),
            call("gh", "api", "--method", "GET", f"repos/{helper.REPO}/branches/release%2Fnext",
                 "--jq", ".commit.sha"),
            call("git", "merge-base", TARGET, HEAD),
            call("entire", "graph", "diff", "--repo", ".", "--base", BASE, "--head", HEAD, "--json"),
        ])

    def test_before_push_requires_fast_forward(self):
        with patch.object(helper, "run", side_effect=[PR, TARGET, TIP, HEAD, BASE]):
            self.assertEqual(helper.revisions(453, True), (BASE, TIP))
        with patch.object(helper, "run", side_effect=[PR, TARGET, TIP, BASE]):
            with self.assertRaisesRegex(ValueError, "fast-forward"):
                helper.revisions(453, True)

    def test_old_publish_commands_fail_before_any_subprocess(self):
        for args in (["453", "--apply"], ["453", "3323", "--before-push", "--apply"]):
            with patch.object(sys, "argv", ["script", *args]), patch.object(sys, "stderr", io.StringIO()), \
                    patch.object(helper, "run") as run, self.assertRaises(SystemExit):
                helper.main()
            run.assert_not_called()

    def test_no_report_on_failure_or_wrong_commit(self):
        for failure in (subprocess.CalledProcessError(1, "entire"),
                        json.dumps(dict(base=BASE, head=TIP))):
            output = io.StringIO()
            with patch.object(sys, "argv", ["script", "453"]), redirect_stdout(output), \
                    patch.object(helper, "run", side_effect=[PR, TARGET, BASE, failure]), \
                    self.assertRaises((ValueError, subprocess.CalledProcessError)):
                helper.main()
            self.assertEqual(output.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
