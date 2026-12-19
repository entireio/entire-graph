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


def digest(binary, fixture, prefix=()):
    # Stream canonical output so comparison never materializes a kernel graph.
    h = hashlib.sha256()
    with fixture.open("rb") as source, subprocess.Popen(
        [binary, *prefix, "dump"], stdin=source, stdout=subprocess.PIPE
    ) as child:
        for chunk in iter(lambda: child.stdout.read(1024 * 1024), b""):
            h.update(chunk)
        if child.wait():
            raise subprocess.CalledProcessError(child.returncode, child.args)
    return h.hexdigest()


def compare(args):
    programs = {"go": args.go.resolve(), "rust": args.rust.resolve()}
    fixture = args.fixture
    prefix = []
    details = {}
    if args.source_jobs:
        prefix = ["--source", fixture.resolve(), str(args.source_jobs)]
        fixture = Path(os.devnull)
        details["jobs"] = args.source_jobs
    else:
        counts = [measure(path, fixture, [])[0] for path in programs.values()]
        if counts[0] != counts[1]:
            raise SystemExit("graph counts differ")
        details["nodes_symbols_edges"] = list(map(int, counts[0].split()))

    # Compare every symbol and edge once before timing. Source mode starts
    # every run from Git, including this validation pass.
    hashes = [digest(path, fixture, prefix) for path in programs.values()]
    if hashes[0] != hashes[1]:
        raise SystemExit("canonical graph dumps differ")
    query = [*prefix, "query", *args.names]
    reference = None
    runs = {key: [] for key in programs}
    # Keep the original cheap EGR1 query warm-up. Source mode already
    # parsed the tree with both engines for validation.
    for i in range(0 if prefix else -1, args.pairs):
        for key in (reversed(programs) if i % 2 else programs):
            data, metrics = measure(programs[key], fixture, query)
            if reference is None:
                reference = data
                if len(data.splitlines()) != len(args.names):
                    raise SystemExit("unexpected query count")
                if not any(int(line.split()[0]) for line in data.splitlines()):
                    raise SystemExit("none of the requested names matched")
            elif data != reference:
                raise SystemExit(f"{key} output changed in pair {i + 1}")
            if i >= 0:
                runs[key].append(metrics)
    return {
        "fixture": args.fixture.resolve().name,
        **details,
        "dump_sha256": hashes[0],
        "queries": list(zip(args.names, reference.decode().splitlines())),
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
    parser.add_argument("--source-jobs", type=int, help="read Git HEAD with 1 to 64 parser workers")
    parser.add_argument("fixture", type=Path, help="EGR1 file or local repo with --source-jobs")
    parser.add_argument("names", nargs="+")
    options = parser.parse_args()
    if options.source_jobs is not None and not 1 <= options.source_jobs <= 64:
        parser.error("--source-jobs must be between 1 and 64")
    if options.pairs < 1 or sys.platform not in ("darwin", "linux"):
        parser.error("requires macOS or Linux and at least one pair")
    print(json.dumps(compare(options), indent=2))
