"""Exercise projection, replay and optional CPU or Metal session verification."""
from contextlib import ExitStack, redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import delta
import pack_snapshot


def snapshot(name, nodes, edges):
    rows = [dict(provider="graph", schema_version="1.7", repo_key="repo",
                 profile="fast", identity_revision="1", tree=name)]
    # Force forward references and independent local node/type order.
    rows.extend(dict(record_type="relation", type=t, from_id=a, to_id=b)
                for a, t, b in edges)
    rows.extend(dict(record_type="symbol", id=v) for v in nodes)
    rows.append(dict(record_type="summary",
                     stats=dict(files=0, symbols=len(nodes), relations=len(edges))))
    return rows


class Bridge(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)
        self.old = snapshot("A", ["same", "gone", "z", "isolated"],
                            [("same", "a", "gone"), ("same", "b", "z"),
                             ("same", "b", "z"), ("gone", "a", "gone")])
        self.new = snapshot("B", ["z", "fresh", "same"],
                            [("fresh", "c", "same"), ("same", "b", "z"),
                             ("fresh", "c", "same"), ("same", "a", "same")])

    def load(self):
        ids, types = {}, {}
        base = None
        for i, rows in enumerate((self.old, self.new)):
            path = self.path / str(i)
            path.write_text("".join(json.dumps(r) + "\n" for r in rows))
            idx = path.with_suffix(".idx")
            with redirect_stdout(io.StringIO()):
                pack_snapshot.pack(path, idx)
            item = delta.Snapshot(path, idx, self.path, ids, types, base)
            if base is None:
                base = item
        return base, item

    def test_added_removed_duplicate_and_reordered(self):
        with patch.object(delta, "BLOCK", 2):
            old, new = self.load()
        result = delta.changes(old, new)
        self.assertEqual(delta.encode(result, 5),
                         "5\n0 0 1 1\n0 1 1 -1\n0 2 2 -1\n1 1 1 -1\n4 0 4 2\n")
        self.assertEqual(delta.encode(result, 5, 8).splitlines()[0], "apply 8 5")
        self.assertEqual(list(new.local), [2, 0, 3, 0, 1])
        delta.validate(old, new, result)
        if os.environ.get("GRAPH_TEST_SESSION"):
            delta.check_session(Path(os.environ["GRAPH_TEST_SESSION"]),
                                self.path / "0.idx", 5, result, new)
        with self.assertRaises(ValueError):
            delta.validate(old, new, {})
        with self.assertRaises(ValueError):
            delta.validate(old, new, {1: -999})

    def test_no_change_and_empty(self):
        self.new = self.old = snapshot("empty", [], [])
        old, new = self.load()
        self.assertEqual(delta.changes(old, new), {})
        delta.validate(old, new, {})

    def test_ready_pair_and_apply(self):
        self.load()
        for i in ("0", "1"):
            folder = self.path / ("d" + i)
            folder.mkdir()
            (self.path / i).rename(folder / "graph.ndjson")
            (self.path / (i + ".idx")).rename(folder / "graph.idx")
            (folder / "ready").touch()
        manifest = self.path / "mapping.json"
        argv = ["delta.py", "--base", str(self.path / "d0"), "--new", str(self.path / "d1"),
                "--generation", "12", "--manifest", str(manifest)]
        result = io.StringIO()
        with patch("sys.argv", argv), redirect_stderr(io.StringIO()), redirect_stdout(result):
            delta.main()
        self.assertEqual(result.getvalue().splitlines()[0], "apply 12 5")
        info = json.loads(manifest.read_text())
        self.assertEqual(info["added"], {"fresh": 4})
        self.assertEqual(info["removed"], {"gone": 1, "isolated": 3})
        self.assertEqual(info["types"], {"a": 1, "b": 2, "c": 4})

    def test_header_mismatch(self):
        self.new[0]["repo_key"] = "other"
        with self.assertRaisesRegex(ValueError, "repo_key"):
            self.load()

    def test_mismatched_type_or_offset(self):
        self.load()
        path = self.path / "0.idx"
        bad = bytearray(path.read_bytes())
        struct.pack_into("<I", bad, 16 + 4*4 + 8, 4)
        path.write_bytes(bad)
        with self.assertRaisesRegex(ValueError, "relation endpoint"):
            delta.Snapshot(self.path / "0", path, self.path, {}, {})

    def test_high_words(self):
        path = self.path / "wide.idx"
        path.write_bytes(struct.pack("<12I", 1, 1, 14, 1, 3, 0, 0, 1, 9, 2, 1, 2))
        with ExitStack() as stack:
            idx = delta.Index(path, (2 << 32) + 14, stack)
            idx.node(0, (1 << 32) + 3)
            idx.edge(0, 0, 0, 0, (2 << 32) + 9)
            with self.assertRaisesRegex(ValueError, "node offset"):
                idx.node(0, 3)


if __name__ == "__main__":
    unittest.main()
