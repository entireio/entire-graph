"""Small regression checks for the parity gate itself."""
from pathlib import Path
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from compare import compare, inspect, verify


class StreamParity(unittest.TestCase):
    def test_mismatch_blocks_timing_or_rejects_timed_output(self):
        stream = (b'{"profile":"fast","tree":"abc"}\n'
                  b'{"record_type":"summary","stats":{"symbols":1,"relations":1}}\n')
        with tempfile.TemporaryDirectory() as root:
            work = Path(root)
            go, rust = work / "go", work / "rust"
            go.write_text("go")
            rust.write_text("rust")
            args = SimpleNamespace(go=go, rust=rust, work=work, references=None,
                                   repos=[work / "one", work / "two"], pairs=1)
            for failure in (4, 6):
                calls = []

                def run(machine, repo, output, profile):
                    self.assertEqual(profile, "fast")
                    calls.append((machine.name, repo.name))
                    output.write_bytes(stream + (b" " if len(calls) == failure else b""))
                    return {}

                with patch("compare.run", run), self.assertRaisesRegex(ValueError, "record 3"):
                    compare(args)
                self.assertEqual(len(calls), failure)
                self.assertEqual(calls[:4], [("go", "one"), ("rust", "one"),
                                             ("go", "two"), ("rust", "two")])

    def test_full_profile_rejects_matching_fast_outputs_before_timing(self):
        with tempfile.TemporaryDirectory() as root:
            work = Path(root)
            go, rust = work / "go", work / "rust"
            go.write_text("go")
            rust.write_text("rust")
            args = SimpleNamespace(go=go, rust=rust, profile="full", work=work,
                                   references=None, repos=[work / "repo"], pairs=1)
            calls = []

            def wrong_profile(machine, repo, output, profile):
                calls.append((machine.name, profile))
                output.write_bytes(b'{"profile":"fast","tree":"abc"}\n'
                                   b'{"record_type":"summary","stats":{"symbols":1,"relations":1}}\n')
                return {}

            with patch("compare.run", wrong_profile), self.assertRaisesRegex(ValueError, "full snapshot"):
                compare(args)
            self.assertEqual(calls, [("go", "full"), ("rust", "full")])

    def test_metadata_only_difference(self):
        with tempfile.TemporaryDirectory() as root:
            a, b = Path(root) / "a", Path(root) / "b"
            a.write_bytes(b'{}\n{"type":"CALLS","confidence":0.92}\n')
            b.write_bytes(a.read_bytes())
            verify(a, b, "test")
            b.write_bytes(a.read_bytes().replace(b"0.92", b"0.93"))
            with self.assertRaisesRegex(ValueError, "record 2"):
                verify(a, b, "test")
            b.write_bytes(b'{}\n')
            with self.assertRaisesRegex(ValueError, "record 2"):
                verify(a, b, "test")

    def test_large_summary_and_truncation(self):
        with tempfile.TemporaryDirectory() as root:
            f = Path(root) / "snapshot"
            data = b'{"tree":"abc","profile":"fast"}\n{"record_type":"file"}\n'
            f.write_bytes(data)
            with self.assertRaises(ValueError):
                inspect(f)
            f.write_bytes(data + b'{"record_type":"summary","stats":{"symbols":1,"relations":1},"detail":"'
                          + b"x" * 100000 + b'"}\n')
            self.assertEqual(inspect(f)["tree"], "abc")
            with self.assertRaises(ValueError):
                inspect(f, "full")
            f.write_bytes(f.read_bytes().replace(b'"fast"', b'"full"'))
            self.assertEqual(inspect(f, "full")["tree"], "abc")


if __name__ == "__main__":
    unittest.main()
