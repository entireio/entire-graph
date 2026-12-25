"""Tests for install.sh's release selection, with a fake gh on PATH, so no
network is used. Run: python3 -m unittest discover -s action -p '*_test.py'
"""

import os
import stat
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))

FAKE_GH = """#!/bin/sh
printf '%s\\n' "$*" >> "$GH_LOG"
exit 1
"""


class ReleaseSelectionTest(unittest.TestCase):
    def run_install(self, version, action_ref):
        tmp = tempfile.mkdtemp()
        bin_dir = os.path.join(tmp, "bin")
        os.mkdir(bin_dir)
        gh = os.path.join(bin_dir, "gh")
        with open(gh, "w") as handle:
            handle.write(FAKE_GH)
        os.chmod(gh, stat.S_IRWXU)
        log = os.path.join(tmp, "gh.log")
        env = {
            "PATH": bin_dir + os.pathsep + os.environ["PATH"],
            "GH_LOG": log,
            "INPUT_VERSION": version,
            "ACTION_REF": action_ref,
            "RUNNER_OS": "Linux",
            "RUNNER_ARCH": "X64",
            "RUNNER_TEMP": tmp,
            "GITHUB_OUTPUT": os.path.join(tmp, "out"),
        }
        result = subprocess.run(["bash", os.path.join(HERE, "install.sh")], env=env, capture_output=True, text=True)
        calls = open(log).read().splitlines() if os.path.exists(log) else []
        return result, calls

    def test_a_commit_pin_without_version_fails_before_any_download(self):
        for ref in ("0123456789abcdef0123456789abcdef01234567", "main", "v1.2.3-fix/branch", ""):
            result, calls = self.run_install("", ref)
            self.assertNotEqual(result.returncode, 0, ref)
            self.assertIn("set the version input", result.stderr, ref)
            self.assertEqual(calls, [], f"{ref!r} called gh: {calls}")

    def test_a_release_tag_ref_selects_that_release(self):
        for ref in ("v0.7.0", "v0.6.1-nightly.202612240610.6fa6758fa"):
            _, calls = self.run_install("", ref)
            self.assertEqual(len(calls), 1, calls)
            self.assertTrue(calls[0].startswith(f"release download {ref} "), calls)
            self.assertNotIn("releases/latest", calls[0])

    def test_the_version_input_wins_over_the_ref(self):
        _, calls = self.run_install("v0.7.1", "0123456789abcdef0123456789abcdef01234567")
        self.assertEqual(len(calls), 1, calls)
        self.assertTrue(calls[0].startswith("release download v0.7.1 "), calls)


if __name__ == "__main__":
    unittest.main()
