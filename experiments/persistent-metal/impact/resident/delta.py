"""Create and check a typed edge delta between two Rust snapshots."""
import argparse
from array import array
from contextlib import ExitStack
import heapq
from itertools import groupby, zip_longest
import json
import mmap
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

MAX_KEYS = 131072
MAX_NODES = 1 << 27
MAX_EDGES = (1 << 30) - 1
BLOCK = 262144


def require(test, msg):
    if not test:
        raise ValueError(msg)


class Index:
    """Cross-check each row against a companion pack_snapshot.py file."""
    def __init__(self, path, size, stack):
        source = stack.enter_context(path.open("rb"))
        data = stack.enter_context(mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ))
        n, m, length, self.types = struct.unpack_from("<4I", data)
        self.n, self.m, self.data = n, m, data
        self.edge_base = 16 + 4 * n
        self.high = self.edge_base + 16 * m if size >= 2**32 else 0
        required = self.edge_base + 16 * m + (4 * (1 + n + m) if self.high else 0)
        require(len(data) == required and self.offset(length, 0) == size,
                "snapshot/index length mismatch")

    def offset(self, low, ordinal):
        if not self.high:
            return low
        return low + (struct.unpack_from("<I", self.data, self.high + ordinal * 4)[0] << 32)

    def node(self, ordinal, pos):
        require(ordinal < self.n, "extra node")
        low = struct.unpack_from("<I", self.data, 16 + 4 * ordinal)[0]
        require(self.offset(low, ordinal + 1) == pos, "node offset mismatch")

    def edge(self, i, x, y, tag, pos):
        require(i < self.m, "extra relation")
        a, b, mask, low = struct.unpack_from("<4I", self.data, self.edge_base + 16 * i)
        require((a, b, mask) == (x, y, 1 << tag) and self.offset(low, 1 + self.n + i) == pos,
                "relation endpoint, type or offset mismatch")


def run_keys(path):
    with path.open("rb") as f:
        while data := f.read(65536):
            keys = array("Q")
            keys.frombytes(data)
            yield from keys


class Snapshot:
    """Keep stable IDs and numeric tables in RAM. Spill sorted edge runs."""
    def __init__(self, path, idx, directory, ids, types, base=None):
        self.runs = []
        self.types = {}
        self.local = array("I", [0]) * len(ids)  # one-based local ordinal per union ID
        defined = bytearray(len(ids))
        self.nodes = self.edges = 0

        def intern(key):
            ordinal = ids.setdefault(key, len(ids))
            if ordinal == len(self.local):
                self.local.append(0)
                defined.append(0)
            if not self.local[ordinal]:
                self.nodes += 1
                self.local[ordinal] = self.nodes
            return ordinal

        def spill():
            name = directory / f"{'new' if base else 'base'}-{len(self.runs)}"
            keys.sort()
            with name.open("wb") as f:
                array("Q", keys).tofile(f)
            keys.clear()
            self.runs.append(name)

        keys = []
        with ExitStack() as stack:
            source = stack.enter_context(path.open("rb"))
            size = path.stat().st_size
            link = Index(idx, size, stack) if idx else None
            self.header = json.loads(source.readline())
            if base:
                for k in ("provider", "schema_version", "repo_key", "identity_revision", "profile"):
                    require(self.header[k] == base.header[k], f"snapshot {k} differs")
            offset = source.tell()
            stats = None
            for line in source:
                require(stats is None, "trailing records after summary")
                row = json.loads(line)
                kind = row["record_type"]
                if kind == "relation":
                    a = intern(row["from_id"])
                    b = intern(row["to_id"])
                    name = row["type"]
                    local_tag = self.types.setdefault(name, len(self.types))
                    tag = types.setdefault(name, len(types))
                    require(tag < 32 and max(a, b) < MAX_NODES, "graph outside packed ID limits")
                    if link:
                        link.edge(self.edges, self.local[a]-1, self.local[b]-1, local_tag, offset)
                    keys.append((a << 32) | (tag << 27) | b)
                    self.edges += 1
                    if len(keys) == BLOCK:
                        spill()
                elif kind in ("file", "symbol", "external"):
                    node = intern(row["id"])
                    require(not defined[node], "duplicate node record")
                    defined[node] = 1
                    if link:
                        link.node(self.local[node]-1, offset)
                elif kind == "summary":
                    stats = row["stats"]
                else:
                    raise ValueError(f"unknown record type {kind}")
                offset += len(line)
            require(len(ids) <= MAX_NODES and self.edges <= MAX_EDGES, "graph too large")
            require(stats and stats["relations"] == self.edges and offset == size,
                    "missing summary or wrong relation count")
            require(defined.count(1) == self.nodes, "undefined edge endpoint")
            if link:
                require((link.n, link.m, link.types) == (self.nodes, self.edges, len(self.types)),
                        "index cardinality mismatch")
            if keys:
                spill()

    def counts(self):
        ordered = heapq.merge(*(run_keys(path) for path in self.runs))
        for key, rows in groupby(ordered):
            yield key, sum(1 for _ in rows)


def changes(before, after):
    # Merge sorted typed edge keys. Do not cancel parallel edges of different types.
    delta = {}
    for key, group in groupby(heapq.merge(((k, -v) for k, v in before.counts()),
                                         after.counts()), key=lambda pair: pair[0]):
        net = sum(v for _, v in group)
        if net:
            delta[key] = net
            require(len(delta) <= MAX_KEYS, "too many changes for one resident patch")
    require(before.edges + sum(v for v in delta.values() if v > 0) <= MAX_EDGES,
            "patch exceeds session capacity")
    return delta


def validate(before, after, delta):
    # Independently replay on the original sorted stream, then compare every
    # rebuilt key and count. This also checks rows of removed nodes disappear.
    def amended():
        # Include keys inserted between existing keys in their proper order.
        updates = iter(sorted(delta.items()))
        change = next(updates, None)
        for key, count in before.counts():
            while change and change[0] < key:
                require(change[1] > 0, "deletion of unknown edge")
                yield change
                change = next(updates, None)
            if change and key == change[0]:
                count += change[1]
                require(count >= 0, "removal underflow")
                change = next(updates, None)
            if count:
                yield key, count
        while change:
            require(change[1] > 0, "deletion of unknown edge")
            yield change
            change = next(updates, None)
    for actual, expected in zip_longest(amended(), after.counts()):
        require(actual == expected, "patched graph differs from rebuilt graph")


def unpack(key):
    return key >> 32, key & (MAX_NODES - 1), 1 << ((key >> 27) & 31)


def encode(delta, n, generation=None):
    head = str(n) if generation is None else f"apply {generation} {len(delta)}"
    lines = [head]
    for key in sorted(delta):
        x, y, mask = unpack(key)
        lines.append(f"{x} {y} {mask} {delta[key]}")
    return "\n".join(lines) + "\n"


def check_session(executable, index, n, delta, after):
    """Check each changed adjacency in both directions against the edited graph."""
    outgoing, incoming = {}, {}
    for key in delta:
        a, b, _ = unpack(key)
        outgoing[a] = []
        incoming[b] = []
    if delta:
        for key, count in after.counts():
            a, b, mask = unpack(key)
            if a in outgoing:
                outgoing[a].extend([(mask, b)] * count)
            if b in incoming:
                incoming[b].extend([(mask, a)] * count)
    with subprocess.Popen([str(executable.resolve()), str(index.resolve()), str(n)],
                          cwd=Path(__file__).resolve().parent, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        def send(command):
            child.stdin.write(command)
            child.stdin.flush()
            return child.stdout.readline().split()

        ready = child.stdout.readline().split()
        require(len(ready) == 4 and ready[0] == "ready" and int(ready[2]) == n,
                "session initialization failed")
        require(send(encode(delta, n, 0)) == ["ok", "1"], "session rejected patch")
        for direction, rows in (("out", outgoing), ("in", incoming)):
            for node, items in rows.items():
                result = send(f"neighbors 1 {node} {direction} 4294967295\n")
                require(result[:3] == ["ok", "1", str(len(items))] and
                        result[3:] == [f"{v}:{mask}" for mask, v in sorted(items)],
                        f"session mismatch at {node} {direction}")
        child.stdin.write("quit\n")
        child.stdin.flush()
        require(child.wait() == 0, "session failed")
        return ready[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True, type=Path, help="original Rust NDJSON or ready directory")
    parser.add_argument("--new", required=True, type=Path, help="edited Rust NDJSON or ready directory")
    parser.add_argument("--base-index", type=Path, help="validate original .idx")
    parser.add_argument("--new-index", type=Path, help="validate edited .idx")
    parser.add_argument("--session", type=Path, help="apply and verify with this resident binary")
    parser.add_argument("--generation", type=int, help="emit an apply request at this generation")
    parser.add_argument("--output", type=Path, help="patch path (default stdout)")
    parser.add_argument("--manifest", type=Path, help="save type, added and removed node mapping")
    args = parser.parse_args()
    for name in ("base", "new"):
        root = getattr(args, name)
        if root.is_dir():
            require((root / "ready").is_file(), f"incomplete {name} directory")
            setattr(args, name, root / "graph.ndjson")
            if getattr(args, name + "_index") is None:
                setattr(args, name + "_index", root / "graph.idx")
    if args.generation is not None and not 0 <= args.generation < 2**64-1:
        parser.error("invalid generation")
    if args.session and not args.base_index:
        parser.error("--session requires --base-index")
    inputs = {p.resolve() for p in [args.base, args.new, args.base_index,
                                    args.new_index, args.session] if p}
    for p in [args.output, args.manifest]:
        if p:
            require(p.resolve() not in inputs, "outputs must differ from each other and inputs")
            inputs.add(p.resolve())
    ids, types = {}, {}
    with tempfile.TemporaryDirectory(prefix="graph-delta-") as tmp:
        old = Snapshot(args.base, args.base_index, Path(tmp), ids, types)
        new = Snapshot(args.new, args.new_index, Path(tmp), ids, types, old)
        n = len(ids)
        summary = dict(union_nodes=n, base_nodes=old.nodes, new_nodes=new.nodes,
                       removed_nodes=n-new.nodes, added_nodes=n-old.nodes,
                       base_edges=old.edges, new_edges=new.edges,
                       base_tree=old.header["tree"], new_tree=new.header["tree"])
        if args.manifest:
            manifest = dict(summary, types={k: 1 << i for k, i in types.items()},
                            added={k: i for k, i in ids.items() if i >= old.nodes},
                            removed={k: i for k, i in ids.items() if not new.local[i]})
        del ids
        delta = changes(old, new)
        validate(old, new, delta)
        summary["changed_keys"] = len(delta)
        if args.session:
            summary["verified_backend"] = check_session(args.session, args.base_index, n, delta, new)
        patch = encode(delta, n, args.generation)
        if args.output:
            args.output.write_text(patch)
        else:
            sys.stdout.write(patch)
        if args.manifest:
            args.manifest.write_text(json.dumps(manifest, indent=2) + "\n")
        print(json.dumps(summary), file=sys.stderr)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, struct.error) as failure:
        sys.exit(f"delta: {failure}")
