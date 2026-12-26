"""Offline checks for how the local merge-base comparison leaves its scratch directory to the tool.

The rule itself (a scratch directory inside a Git repository is refused, with a
message naming it) belongs to tools/mergebasecompare and is tested there.
"""

import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("compare", Path(__file__).with_name("merge-base-compare.py"))
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)

CHECK = ["go", "run", "./tools/mergebasecompare", "check-work"]


@unittest.skipIf(os.name == "nt", "the script stops earlier on Windows")
class ScratchDirTests(unittest.TestCase):
    def setUp(self):
        self.cache = Path(tempfile.mkdtemp()).resolve()
        self.addCleanup(shutil.rmtree, self.cache, True)

    def run_main(self, check_code):
        commands = []

        def fake_run(command, **kwargs):
            commands.append(list(command))
            return subprocess.CompletedProcess(command, check_code if command == CHECK else 0)

        def fake_build(src, dest, target):
            dest.mkdir(parents=True, exist_ok=True)

        with patch.object(sys, "argv", ["script", "--no-fetch", "--cache-dir", str(self.cache)]), \
                patch.object(helper.subprocess, "run", side_effect=fake_run), \
                patch.object(helper, "git", return_value="0123456789abcdef") as git, \
                patch.object(helper, "build", side_effect=fake_build) as build, \
                patch.object(helper, "extract") as extract:
            code = helper.main()
        return code, commands, git, build, extract

    def test_refusal_stops_the_run_before_anything_is_built(self):
        code, commands, git, build, extract = self.run_main(check_code=2)
        self.assertEqual(code, 2)
        self.assertEqual(commands, [CHECK])
        git.assert_not_called()
        build.assert_not_called()
        extract.assert_not_called()

    def test_the_tool_makes_its_own_scratch_directory(self):
        code, commands, _, build, _ = self.run_main(check_code=0)
        self.assertEqual(code, 0)
        self.assertEqual(commands[0], CHECK)
        run = [c for c in commands[1:] if len(c) > 1 and c[1] == "run"]
        self.assertEqual(len(run), 1)
        self.assertNotIn("--work", run[0])
        self.assertTrue(build.called)


if __name__ == "__main__":
    unittest.main()
