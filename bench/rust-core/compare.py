#!/usr/bin/env python3
"""Check graph parity, then time fresh CLI processes on one shared fixture."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time


def measure(binary, fixture, args):
    # wait4 returns resource use for this child only. A cumulative maximum
    # across children would hide any memory advantage of the second binary.
    with fixture.open("rb") as source, tempfile.TemporaryFile() as output:
        start = time.monotonic()
        with subprocess.Popen([binary, *args], stdin=source, stdout=output) as child:
            _, status, usage = os.wait4(child.pid, 0)
            elapsed = time.monotonic() - start
            child.returncode = os.waitstatus_to_exitcode(status)
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, child.args)
        output.seek(0)
        data = output.read()
    return data, {
        "wall_s": elapsed,
        "cpu_s": usage.ru_utime + usage.ru_stime,
        "peak_mib": usage.ru_maxrss / (1024**2 if sys.platform == "darwin" else 1024),
    }


def digest(binary, fixture):
    # Stream canonical output so comparison never materializes a kernel graph.
    h = hashlib.sha256()
    with fixture.open("rb") as source, subprocess.Popen(
        [binary, "dump"], stdin=source, stdout=subprocess.PIPE
    ) as child:
        for chunk in iter(lambda: child.stdout.read(1024 * 1024), b""):
            h.update(chunk)
        if child.wait():
            raise subprocess.CalledProcessError(child.returncode, child.args)
    return h.hexdigest()


def compare(args):
    programs = {"go": args.go.resolve(), "rust": args.rust.resolve()}
    # Also warms both program images and the filesystem cache.
    counts = [measure(path, args.fixture, [])[0] for path in programs.values()]
    hashes = [digest(path, args.fixture) for path in programs.values()]
    if counts[0] != counts[1] or hashes[0] != hashes[1]:
        raise SystemExit("graph counts or canonical dumps differ")
    query = ["query", *args.names]
    answers = [measure(p, args.fixture, query)[0] for p in programs.values()]
    if answers[0] != answers[1] or len(answers[0].splitlines()) != len(args.names):
        raise SystemExit("two-hop traversal results differ")
    if not any(int(line.split()[0]) for line in answers[0].splitlines()):
        raise SystemExit("none of the requested names matched")
    runs = {key: [] for key in programs}
    for i in range(args.pairs):
        for key in (reversed(programs) if i % 2 else programs):
            data, metrics = measure(programs[key], args.fixture, query)
            if data != answers[0]:
                raise SystemExit(f"{key} output changed in pair {i + 1}")
            runs[key].append(metrics)
    return {
        "fixture": args.fixture.name,
        "nodes_symbols_edges": list(map(int, counts[0].split())),
        "dump_sha256": hashes[0],
        "queries": list(zip(args.names, answers[0].decode().splitlines())),
        "median": {
            name: {k: statistics.median(r[k] for r in rows) for k in rows[0]}
            for name, rows in runs.items()
        },
        "runs": runs,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--go", required=True, type=Path)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--pairs", type=int, default=4)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("names", nargs="+")
    options = parser.parse_args()
    if options.pairs < 1 or sys.platform not in ("darwin", "linux"):
        parser.error("requires macOS or Linux and at least one pair")
    print(json.dumps(compare(options), indent=2))
