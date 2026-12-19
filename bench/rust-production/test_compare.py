"""Small regression checks for the parity gate itself."""
from pathlib import Path
import tempfile
import unittest

from compare import inspect, verify


class StreamParity(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
