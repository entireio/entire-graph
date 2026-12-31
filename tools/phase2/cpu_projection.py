"""Compare a tiny mixed-language snapshot with direct indexes and warm replay."""

import argparse
import json
import os
from pathlib import Path
import re
import struct
import subprocess
from tempfile import TemporaryDirectory

from languages import cases


def verify(raw, index):
    """Build an independent ordinal/offset oracle from the public records."""
    offsets, edges, kinds = {}, [], {}
    pos = 0
    for line in raw.splitlines(keepends=True):
        row = json.loads(line)
        kind = row.get("record_type")
        if kind in ("file", "symbol", "external"):
            offsets[row["id"]] = pos
        elif kind == "relation":
            for key in ("from_id", "to_id"):
                offsets.setdefault(row[key], None)
            mask = kinds.setdefault(row["type"], 1 << len(kinds))
            edges.append((row["from_id"], row["to_id"], mask, pos))
        pos += len(line)
    if not edges or any(value is None for value in offsets.values()):
        raise ValueError("Incomplete endpoint coverage")
    ordinals = {key: i for i, key in enumerate(offsets)}
    words = [len(offsets), len(edges), pos, len(kinds), *offsets.values()]
    for source, target, mask, start in edges:
        words.extend((ordinals[source], ordinals[target], mask, start))
    if index.read_bytes() != struct.pack(f"<{len(words)}I", *words):
        raise ValueError("Index differs from ordered snapshot")


def compare(expected, actual, case):
    if expected == actual:
        return
    for i, (a, b) in enumerate(zip(expected.splitlines(), actual.splitlines())):
        if a != b:
            raise ValueError(f"{case} record {i}: {a[:320]} != {b[:320]}")
    raise ValueError(f"{case} snapshot length changed")


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("binary", type=Path)
    args.add_argument("--reference", type=Path)
    args.add_argument("--profile", choices=("fast", "full"), default="full")
    cfg = args.parse_args()
    env = dict(os.environ, ENTIRE_GRAPH_NEXT="all")
    env.pop("ENTIRE_GRAPH_RESIDENT_CACHE", None)
    with TemporaryDirectory() as directory:
        root = Path(directory)
        repo = root / "source"
        repo.mkdir()

        def git(*argv):
            subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "-c",
                            "user.name=Local", "-c", "user.email=local@example.invalid",
                            "-c", "commit.gpgsign=false", *argv], cwd=repo, check=True)

        git("init", "-q")
        inputs = list(cases())
        for i, (_, _, name, data, _, _) in enumerate(inputs):
            path = repo / str(i) / name
            path.parent.mkdir()
            path.write_bytes(data)
        for step in ("base", "edit"):
            if step == "edit":
                # Change one declaration while all other readers stay in place.
                (repo / "0" / inputs[0][2]).write_bytes(inputs[0][4])
            git("add", ".")
            git("commit", "-qm", step)
            args = ["--profile", cfg.profile, repo]
            binary = cfg.binary.resolve()
            raw = subprocess.check_output([binary, *args], env=env)
            if cfg.reference:
                ref = subprocess.check_output([cfg.reference.resolve(), *args], env=env)
                compare(ref, raw, f"{step} cold")
            cache = root / "cache"
            for attempt in (0, 1):
                idx = root / f"{step}-{attempt}.idx"
                run = subprocess.run(
                    [binary, "--resident", idx, cfg.profile, repo],
                    env=dict(env, ENTIRE_GRAPH_RESIDENT_CACHE=str(cache),
                             ENTIRE_GRAPH_CPU_TRACE="1"),
                    capture_output=True,
                )
                if run.returncode:
                    raise RuntimeError(run.stderr.decode(errors="replace")[-1000:])
                compare(raw, run.stdout, f"{step}/{attempt}")
                verify(raw, idx)
                stats = re.search(rb"graph-reuse declarations=(\d+) resolutions=(\d+)", run.stderr)
                if not stats or (attempt and not all(int(n) for n in stats.groups())):
                    raise ValueError(f"Missing cache reuse: {run.stderr[-300:]}")
                print(len(inputs), cfg.profile, step, attempt, stats[0].decode(), flush=True)
        # A partial write must never cause a partial snapshot.
        frames, = cache.glob("*.frames")
        with frames.open("r+b") as stream:
            stream.truncate(80)
        recovered = subprocess.check_output(
            [binary, *args], env=dict(env, ENTIRE_GRAPH_RESIDENT_CACHE=str(cache))
        )
        compare(raw, recovered, "truncated cache")


if __name__ == "__main__":
    main()
