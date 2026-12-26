"""Offline checks for the scratch directory the local merge-base comparison chooses."""

import importlib.util
import io
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("compare", Path(__file__).with_name("merge-base-compare.py"))
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)


class ScratchDirTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp()).resolve()
        self.addCleanup(shutil.rmtree, self.root, True)
        if helper.enclosing_repository(self.root) is not None:
            self.skipTest("the system temporary directory lies inside a Git repository")

    def test_scratch_is_made_in_the_temporary_directory_outside_any_repository(self):
        tmp = self.root / "tmp"
        tmp.mkdir()
        with patch.object(tempfile, "tempdir", str(tmp)):
            work = helper.scratch_dir()
        self.assertIsNotNone(work)
        self.assertEqual(work.parent, tmp)
        self.assertTrue(work.is_dir())
        self.assertIsNone(helper.enclosing_repository(work))

    def test_temporary_directory_inside_a_repository_is_refused(self):
        # A home directory that is itself a repository, as a .git directory
        # or as a .git file (a worktree or submodule), both count.
        for marker in ("dir", "file"):
            with self.subTest(marker=marker):
                home = self.root / marker
                tmp = home / "tmp"
                tmp.mkdir(parents=True)
                if marker == "dir":
                    (home / ".git").mkdir()
                else:
                    (home / ".git").write_text("gitdir: elsewhere\n")
                with patch.object(tempfile, "tempdir", str(tmp)), \
                        patch.object(sys, "stderr", new_callable=io.StringIO) as err:
                    self.assertIsNone(helper.scratch_dir())
                self.assertIn(f"lies inside the Git repository {home}", err.getvalue())
                self.assertIn("TMPDIR", err.getvalue())
                self.assertEqual(list(tmp.iterdir()), [])

    @unittest.skipIf(os.name == "nt", "the script stops earlier on Windows")
    def test_refusal_stops_the_run_before_anything_is_built(self):
        home = self.root / "home"
        tmp = home / "tmp"
        tmp.mkdir(parents=True)
        (home / ".git").mkdir()
        with patch.object(tempfile, "tempdir", str(tmp)), patch.object(sys, "argv", ["script", "--no-fetch"]), \
                patch.object(sys, "stderr", new_callable=io.StringIO), \
                patch.object(helper, "git") as git, patch.object(helper, "build") as build, \
                patch.object(helper, "extract") as extract:
            self.assertEqual(helper.main(), 2)
        git.assert_not_called()
        build.assert_not_called()
        extract.assert_not_called()


if __name__ == "__main__":
    unittest.main()
