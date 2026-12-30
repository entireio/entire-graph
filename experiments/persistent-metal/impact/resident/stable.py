"""Serve generation-checked edits and neighbor queries by exact stable graph ID."""
import argparse
from contextlib import ExitStack
from functools import lru_cache
import hashlib
import json
import mmap
import os
from pathlib import Path
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent


def mapping(stack, path):
    file = stack.enter_context(path.open("rb"))
    return stack.enter_context(mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ))


class Session:
    """One local immutable projection plus a bounded, process-local overlay."""

    def __init__(self, stack, directory, reserve, executable):
        if not (directory / "ready").is_file():
            raise ValueError("incomplete snapshot")
        index = self.index = mapping(stack, directory / "graph.idx")
        keys = self.keys = mapping(stack, directory / "graph.keys")
        self.raw = mapping(stack, directory / "graph.ndjson")
        n, e, size, t = struct.unpack_from("<4I", index)
        self.n = n
        self.high = 16 + 4*n + 16*e
        if len(index) > self.high:
            size |= struct.unpack_from("<I", index, self.high)[0] << 32
        else:
            self.high = 0
        self.end = len(keys) - 32
        h = hashlib.sha256(b"graph-resident-keys-v1" + struct.pack("<Q", self.end))
        h.update(index)
        h.update(memoryview(keys)[:self.end])
        if keys[self.end:] != h.digest() or size != len(self.raw) or keys.readline() != self.raw.readline():
            raise ValueError("incompatible saved projection")
        self.types = json.loads(keys.readline())
        self.start = keys.tell()
        if len(self.types) != t or not 0 <= reserve <= (1 << 27) - n:
            raise ValueError("invalid type table or reservation")
        self.reserve = reserve
        self.extra = {}
        self.appended = []
        self.generation = 0
        command = [executable] if executable else ["bash", "session.sh"]
        self.proc = stack.enter_context(subprocess.Popen(
            [*command, directory.resolve() / "graph.idx", str(n + reserve)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, cwd=HERE))
        ready = self.proc.stdout.readline().split()
        if len(ready) != 4 or ready[0] != "ready" or list(map(int, ready[2:])) != [n+reserve, e]:
            raise RuntimeError("session failed to start")
        self.backend = ready[1]
        self.lookup = lru_cache(maxsize=4096)(self._lookup)
        self.ident = lru_cache(maxsize=4096)(self._ident)
        stack.callback(self.lookup.cache_clear)
        stack.callback(self.ident.cache_clear)

    def _lookup(self, key):
        # Only search the ordered base. Newly assigned slots are mutable.
        lo, hi = self.start, self.end
        while lo < hi:
            mid = (lo + hi) // 2
            first = max(lo, self.keys.rfind(b"\n", lo, mid) + 1)
            last = self.keys.find(b"\n", first, hi)
            if last < 0:
                raise ValueError("truncated dictionary")
            name, slot = json.loads(self.keys[first:last])
            if name == key:
                if self.ident(slot) != key:
                    raise ValueError("node identity mismatch")
                return slot
            if name < key:
                lo = last + 1
            else:
                hi = first
        return None

    def _ident(self, slot):
        if slot >= self.n:
            return self.appended[slot - self.n]
        off = struct.unpack_from("<I", self.index, 16 + 4*slot)[0]
        if self.high:
            off |= struct.unpack_from("<I", self.index, self.high + 4 + 4*slot)[0] << 32
        return json.loads(self.raw[off:self.raw.find(b"\n", off)])["id"]

    def invoke(self, text, expected):
        self.proc.stdin.write(text + "\n")
        self.proc.stdin.flush()
        row = self.proc.stdout.readline().split()
        if row[:2] == ["error", "rejected"]:
            raise ValueError("resident graph rejected update or query")
        if row[:2] != ["ok", str(expected)]:
            raise RuntimeError("lost session synchronization")
        return row[2:]

    def request(self, req):
        if type(req["generation"]) is not int or req["generation"] != self.generation:
            raise ValueError("stale generation")
        pending = {}

        def node(key, create=False):
            if not isinstance(key, str) or not key:
                raise ValueError("expected a stable ID")
            slot = self.extra.get(key)
            if slot is None:
                slot = self.lookup(key)
            if slot is not None:
                return slot
            if not create:
                raise ValueError("unknown node")
            if key not in pending and len(pending) + len(self.extra) >= self.reserve:
                raise ValueError("insufficient reserved nodes")
            return pending.setdefault(key, self.n + len(self.extra) + len(pending))

        if req["op"] == "apply":
            changes = req["changes"]
            if not isinstance(changes, list) or len(changes) > 131072:
                raise ValueError("invalid change batch")
            tags = self.types.copy()
            lines = [f"apply {self.generation} {len(changes)}"]
            for edge in changes:
                kind, amount = edge["type"], edge["delta"]
                if not isinstance(kind, str) or not kind or type(amount) is not int or not 0 < abs(amount) < 1 << 30:
                    raise ValueError("invalid type or multiplicity")
                if kind not in tags:
                    if len(tags) == 32:
                        raise ValueError("no free type bits")
                    tags.append(kind)
                a = node(edge["from_id"], True)
                b = node(edge["to_id"], True)
                lines.append(f"{a} {b} {1 << tags.index(kind)} {amount}")
            self.invoke("\n".join(lines), self.generation + 1)
            # Publish new names only after the device confirms the generation.
            self.generation += 1
            self.extra.update(pending)
            self.appended.extend(pending)
            self.types = tags
            return dict(generation=self.generation)
        if req["op"] != "neighbors" or req["direction"] not in ("in", "out"):
            raise ValueError("expected apply or directed neighbors")
        direction = req["direction"]
        slot = node(req["id"])
        mask = 0xffffffff if "type" not in req else 1 << self.types.index(req["type"])
        row = self.invoke(f"neighbors {self.generation} {slot} {direction} {mask}", self.generation)
        if int(row[0]) != len(row)-1:
            raise RuntimeError("incomplete result")
        items = []
        for field in row[1:]:
            other, bit = map(int, field.split(":"))
            items.append(dict(id=self.ident(other), type=self.types[bit.bit_length()-1]))
        return dict(generation=self.generation, neighbors=items)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--reserve", type=int, default=0)
    args = parser.parse_args()
    with ExitStack() as stack:
        session = Session(stack, args.directory, args.reserve, os.getenv("GRAPH_SESSION"))
        print(json.dumps(dict(backend=session.backend, generation=0)), flush=True)
        for line in sys.stdin:
            try:
                output = session.request(json.loads(line))
            except (KeyError, ValueError, TypeError) as error:
                output = dict(error=str(error), generation=session.generation)
            print(json.dumps(output), flush=True)


if __name__ == "__main__":
    main()
