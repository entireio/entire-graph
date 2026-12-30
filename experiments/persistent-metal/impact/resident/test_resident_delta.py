"""Test a prebuilt Rust resident_delta binary. Override its path with RESIDENT_DELTA."""
from collections import Counter
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[4]
BINARY = Path(os.environ.get("RESIDENT_DELTA",
                             ROOT / "rust/graph-core/target/release/examples/resident_delta"))
PACK = Path(os.environ.get("RESIDENT_INDEX", BINARY.with_name("resident_index")))
HEADER = dict(provider="entire-graph", schema_version="1.7", repo_key="example",
              identity_revision="1", profile="fast", totals_in_summary=True)


def snapshot(nodes, edges):
    # Forward references exercise first-use ordinals before declarations.
    rows = [HEADER]
    rows.extend(dict(record_type="relation", from_id=a, to_id=b, type=t) for a, b, t in edges)
    rows.extend(dict(record_type="symbol", id=x) for x in nodes)
    rows.append(dict(record_type="summary",
                     stats=dict(files=0, symbols=len(nodes), relations=len(edges))))
    return rows


def encode(rows):
    # A stable ID may have different raw JSON representations in adjacent rows.
    return "".join(json.dumps(row, ensure_ascii=(i % 2 == 0)) + "\n"
                   for i, row in enumerate(rows)).encode()


def reference(old, new):
    # Direct signed occurrence counts, independent of both delta implementations.
    ids, types, counts = {}, {}, Counter()
    for (nodes, edges), sign in ((old, -1), (new, 1)):
        for a, b, kind in edges:
            source = ids.setdefault(a, len(ids))
            target = ids.setdefault(b, len(ids))
            mask = types.setdefault(kind, 1 << len(types))
            counts[source, mask, target] += sign
        for node in nodes:
            ids.setdefault(node, len(ids))
    patch = [str(len(ids))]
    for (a, mask, b), value in sorted(counts.items()):
        if value:
            patch.append(f"{a} {b} {mask} {value}")
    return ("\n".join(patch) + "\n").encode()


class ResidentDelta(unittest.TestCase):
    def pack(self, folder, rows):
        folder.mkdir()
        data = encode(rows)
        result = subprocess.run([PACK, folder / "graph.idx", folder / "graph.keys"],
                                input=data, capture_output=True, timeout=10, check=True)
        self.assertEqual(result.stdout, data)

    def test_dictionary_integrity(self):
        with tempfile.TemporaryDirectory() as tmp:
            base, edit = Path(tmp) / "base", Path(tmp) / "edit"
            self.pack(base, snapshot(["a", "b"], [("b", "a", "A")]))
            self.pack(edit, snapshot(["b", "a"], [("a", "b", "B")]))
            for name in ("graph.idx", "graph.keys"):
                with self.subTest(name=name):
                    path = edit / name
                    data = path.read_bytes()
                    path.write_bytes(bytes([data[0] ^ 1]) + data[1:])
                    proc = subprocess.run([BINARY, "--indexed", base, edit],
                                          capture_output=True, timeout=10)
                    self.assertGreater(proc.returncode, 0)
                    self.assertIn(b"checksum", proc.stderr)
                    self.assertEqual(proc.stdout, b"")
                    path.write_bytes(data)

    def check(self, old, new, expected=None):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp) / "base.ndjson"
            base.write_bytes(encode(old))
            proc = subprocess.run([BINARY, base], input=encode(new), capture_output=True,
                                  timeout=10)
            if expected is not None:
                left, right = Path(tmp) / "base", Path(tmp) / "edit"
                self.pack(left, old)
                self.pack(right, new)
                indexed = subprocess.run([BINARY, "--indexed", left, right],
                                         capture_output=True, timeout=10, check=True)
                self.assertEqual(indexed.stdout, expected)
        if expected is None:
            self.assertGreater(proc.returncode, 0, proc.stderr)
            self.assertEqual(proc.stdout, b"")
        else:
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(proc.stdout, expected)

    def test_typed_multisets(self):
        rng = random.Random(85571)
        names = [f'path/符号\\"{i}:foo' for i in range(60)]
        tags = [f"T{i}" for i in range(32)]

        def sample(nodes):
            return [(rng.choice(nodes), rng.choice(nodes), rng.choice(tags)) for _ in range(250)]

        for case in range(24):
            with self.subTest(case=case):
                left, right = names[:55], names[7:]
                rng.shuffle(left)
                rng.shuffle(right)
                common = sample(names[7:55])
                before = sample(left) + common * 3
                after = common * 2 + sample(right)
                rng.shuffle(after)
                expected = reference((left, before), (right, after))
                self.check(snapshot(left, before), snapshot(right, after), expected)

    def test_empty_and_isolated(self):
        empty = snapshot([], [])
        self.check(empty, empty, b"0\n")
        self.check(snapshot(["foo"], []), empty, b"1\n")

    def test_no_patch_on_invalid_input(self):
        empty = snapshot([], [])
        cases = {
            "duplicate ID": snapshot(["foo", "foo"], []),
            "missing endpoint": snapshot(["foo"], [("foo", "absent", "A")]),
            "33 types": snapshot(["foo"], [("foo", "foo", str(k)) for k in range(33)]),
            "missing summary": empty[:-1],
            "wrong repository": [dict(HEADER, repo_key="other"), empty[1]],
            "trailing records": empty + [empty[-1]],
        }
        for name, rows in cases.items():
            with self.subTest(name=name):
                self.check(empty, rows)


if __name__ == "__main__":
    unittest.main()
