"""Replay self loops, duplicate edges and malformed generations against a scalar oracle."""
from collections import Counter
import os
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile


def index(path, n, edges):
    with path.open("wb") as f:
        f.write(struct.pack("<4I", n, len(edges), 0, 32))
        f.write(bytes(4 * n))
        for triple in edges:
            f.write(struct.pack("<4I", *triple, 0))


def script(n, initial):
    rng = random.Random(813)
    graph = Counter(initial)
    lines, expected = [], []

    def send(command, result):
        lines.append(command)
        expected.append(result)

    def lookup(g, v, direction, mask):
        found = []
        for (a, b, t), copies in graph.items():
            if direction == "in":
                a, b = b, a
            if a == v and t & mask:
                found.extend([(t, b)] * copies)
        values = "".join(f" {b}:{t}" for t, b in sorted(found))
        send(f"neighbors {g} {v} {direction} {mask}", f"ok {g} {len(found)}{values}")

    def query(g):
        rows, counts = [], []
        masks = [0, 1, 4, 1 << 31, 0x55555555, 0xFFFFFFFF]
        for mask in masks:
            incoming, outgoing = [0] * n, [0] * n
            for (a, b, t), copies in graph.items():
                if t & mask:
                    incoming[b] += copies
                    outgoing[a] += copies
            for i, j in [(0, 0), (0, 1), (1, 0), (1, 1), (4, 3)]:
                rows.append(f"{mask} {i} {j}")
                counts.append(sum(x >= i and y >= j for x, y in zip(incoming, outgoing)))
        send(f"count {g} {len(rows)}\n" + "\n".join(rows),
             f"ok {g} " + " ".join(map(str, counts)))

    query(0)
    lookup(0, 0, "out", 0xFFFFFFFF)
    for g in range(12):
        send(f"apply {g} 1\n0 0 2 -100", f"error rejected {g}")
        send(f"apply {g} 1\n0 0 3 1", f"error rejected {g}")
        send(f"apply {g} 1\n{n} 0 1 1", f"error rejected {g}")
        send(f"apply {g+1} 0", f"error rejected {g}")
        send(f"count {g} 0", f"error rejected {g}")
        send(f"neighbors {g+1} 0 in 1", f"error rejected {g}")
        changes = Counter()
        for _ in range(15):
            k = rng.choice([k for k, v in graph.items() if v])
            graph[k] -= 1
            changes[k] -= 1
            k = (rng.randrange(n), rng.randrange(n), 1 << rng.randrange(32))
            graph[k] += 1
            changes[k] += 1
        # First subtract repeated base copies. Then add and cancel fresh copies.
        delta = -17 if g % 2 == 0 else 17
        changes[0, 0, 1 << 31] += delta
        graph[0, 0, 1 << 31] += delta
        rows = [f"{a} {b} {t} {v}" for (a, b, t), v in changes.items() if v]
        send(f"apply {g} {len(rows)}\n" + "\n".join(rows), f"ok {g+1}")
        query(g+1)
        for direction in ["in", "out"]:
            lookup(g+1, 0, direction, 0xFFFFFFFF)
            lookup(g+1, rng.randrange(n), direction, 0x55555555)
    send("status", "ok 12")
    return "\n".join(lines + ["quit", ""]), expected


def run(binary, mode, path, commands, expected, backend):
    proc = subprocess.run([str(binary.resolve()), str(path)], text=True,
                          env=dict(os.environ, ENTIRE_GRAPH_GPU=mode),
                          input=commands, stdout=subprocess.PIPE, check=True)
    lines = proc.stdout.splitlines()
    assert lines[0].split()[1] == backend, lines[0]
    assert len(lines) == len(expected) + 1
    for i, (got, want) in enumerate(zip(lines[1:], expected)):
        assert got == want, (i, got[:160], want[:160])
    print(binary.name, mode, lines[0], len(expected), "responses matched")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "input.idx"
        rng = random.Random(170)
        n = 129
        edges = [(0, 0, 1 << 31)] * 1300
        edges += [(rng.randrange(n), rng.randrange(n), 1 << rng.randrange(32))
                  for _ in range(2049)]
        index(path, n, edges)
        commands, expected = script(n, edges)
        for j, binary in enumerate(map(Path, sys.argv[1:])):
            for mode in ("cpu", "auto", "metal"):
                backend = "metal" if j == 1 and mode == "metal" else "cpu"
                run(binary, mode, path, commands, expected, backend)
        index(path, 0, [])
        run(Path(sys.argv[-1]), "metal", path, "count 0 1\n1 0 0\nquit\n", ["ok 0 0"], "cpu")
