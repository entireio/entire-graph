#!/usr/bin/env python3
"""Run literal Go test names locally, using the same binary protocol as CI."""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import run_shard

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def corpus_paths(directory: Path, names: list[str], inventory: list[str]) -> list[str]:
    """Mirror runCorpusShard's sorted archive assignment, then prove the
    exact TestCorpusNN/fixture path ran from the test events.
    """
    if not any(name.startswith(("cases/", "corpus/")) for name in names):
        return names
    groups = sorted(name for name in inventory if re.fullmatch(r"TestCorpus\d\d", name))
    if not groups or groups != [f"TestCorpus{i:02}" for i in range(len(groups))]:
        raise ValueError("incomplete compiled corpus inventory")
    base = directory / "testdata"
    fixtures = sorted(path.relative_to(base).with_suffix("").as_posix()
                      for path in base.rglob("*.fixture"))
    tests = {name: f"{groups[i % len(groups)]}/{name}" for i, name in enumerate(fixtures)}
    return [tests.get(name, name) for name in names]


def selection(names: list[str], inventory: list[str]) -> str:
    """Anchor each path segment. Keep alternatives at the top level so
    TestA/x and TestB/y never also select TestA/y and TestB/x.
    """
    if not names or len(set(names)) != len(names):
        raise ValueError("provide distinct, literal test names")
    roots = set(inventory)
    paths = set(names)
    patterns = []
    for name in names:
        parts = name.split("/")
        if (not all(parts) or not parts[0].startswith(("Test", "Fuzz", "Example"))
                or parts[0] not in roots or any(ch.isspace() for ch in name)):
            raise ValueError(f"unknown test or invalid path {name!r} (use literal names, not regexes)")
        if any("/".join(parts[:i]) in paths for i in range(1, len(parts))):
            raise ValueError(f"both {name!r} and a parent were requested")
        patterns.append("/".join("^" + re.escape(part) + "$" for part in parts))
    return "|".join(patterns)


def estimate(package: str, names: list[str]) -> str:
    # These are historical root times on CI, not a wall-clock prediction.
    suffix = "" if os.name == "nt" else ".darwin-arm64"
    source = HERE / f"historical-weights{suffix}.json"
    if not source.is_file():
        return "no historical timing"
    rows = json.loads(source.read_text(encoding="utf-8"))["weights"]
    seconds = {row["name"]: row["seconds"] for row in rows if row["package"] == package}
    roots = {name.partition("/")[0] for name in names}
    known = [seconds[name] for name in sorted(roots) if name in seconds]
    if not known:
        return "no historical timing"
    platform = "Windows" if os.name == "nt" else "macOS"
    return f"{sum(known):.1f}s summed {platform} CI time for {len(known)}/{len(roots)} whole roots"


def verify(events, requested: list[str]) -> str:
    outcomes = {}
    failures = []
    locations = {}
    started = set()
    package_passed = False
    timed_out = False
    for line in events:
        event = json.loads(line)
        name, action = event.get("Test"), event["Action"]
        if "panic: test timed out" in event.get("Output", ""):
            timed_out = True
        if not name:
            if action in ("pass", "fail", "skip"):
                package_passed = action == "pass"
            continue
        if action == "run":
            started.add(name)
        elif action in ("pass", "skip", "fail"):
            outcomes[name] = action
            if action == "fail":
                failures.append(name)
        elif action == "output":
            match = re.match(r"\s*([\w.-]+\.go:\d+):", event["Output"])
            if match:
                locations.setdefault(name, match[1])
    unfinished = sorted(started - outcomes.keys())
    missing = [name for name in requested if outcomes.get(name) != "pass"]
    # Parents of requested paths and children of requested tests are legitimate.
    # A sibling of a requested subtest is an accidental expansion.
    extra = sorted(name for name in outcomes
                   if not any(name == path or name.startswith(path + "/") or path.startswith(name + "/")
                              for path in requested))
    if timed_out or unfinished or failures or missing or extra or not package_passed:
        detail = list(dict.fromkeys(unfinished + failures + missing + extra))[:6]
        states = ["timed out"] if timed_out else []
        for name in detail:
            status = "unfinished" if name in unfinished else outcomes.get(name, "missing")
            location = f" ({locations[name]})" if name in locations else ""
            states.append(f"{name}={status}{location}")
        if extra:
            states.append("unrequested tests ran")
        if not package_passed:
            states.append("package did not pass")
        raise ValueError(", ".join(states)[:800])
    return (f"{len(requested)} requested passed, "
            f"{sum(value == 'skip' for value in outcomes.values())} skipped descendants")


def run(args, log) -> str:
    directory = (ROOT / args.package).resolve()
    if (directory == ROOT or not directory.is_relative_to(ROOT) or not directory.is_dir()
            or not args.package.startswith("./") or "..." in args.package or ".." in Path(args.package).parts):
        raise ValueError("specify one package directory such as ./internal/cli")
    rel = directory.relative_to(ROOT).as_posix()
    go = shutil.which("go")
    if not go:
        raise ValueError("Go is not installed")
    package = "github.com/entireio/entire-graph/" + rel
    env = run_shard.direct_test_environment(dict(os.environ), directory, Path(go).parent)
    with tempfile.TemporaryDirectory(prefix="graph-focus-") as tmp:
        binary = Path(tmp).resolve() / ("focus.test.exe" if os.name == "nt" else "focus.test")
        subprocess.run([go, "test", "-c", "-o", str(binary), "./" + rel], cwd=ROOT,
                       stdout=log, stderr=subprocess.STDOUT, check=True)
        inventory = run_shard.list_binary_names(binary, directory, env, package)
        inventory = [name for name in inventory if not name.startswith("Benchmark")]
        names = corpus_paths(directory, args.names, inventory) if rel == "internal/corpus" else args.names
        pattern = selection(names, inventory)
        count = len({name.partition("/")[0] for name in names})
        sample = ", ".join(names[:3]) + (" …" if len(names) > 3 else "")
        print(f"{args.package} matched {count} of {len(inventory)} compiled roots for {len(names)} "
              f"literal paths ({sample}). {estimate(package, names)}", flush=True)
        if args.plan:
            return "preview only, subtests are checked at execution time"
        command = run_shard.shard_command_arguments(package, binary, "10m", pattern, None)
        offset = log.tell()
        result = subprocess.run([go, *command], cwd=directory, env=env, stdout=log, stderr=subprocess.STDOUT)
        log.seek(offset)
        summary = verify(log, names)
        result.check_returncode()
        return summary


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", action="store_true", help="compile and check names without running tests")
    parser.add_argument("package")
    parser.add_argument("names", nargs="+", help="TestName, TestName/subtest or a corpus fixture such as cases/swift")
    args = parser.parse_args()
    start = time.monotonic()
    with tempfile.NamedTemporaryFile(prefix="graph-focus-", suffix=".log", delete=False) as log:
        print(f"Log: {log.name}", flush=True)
        try:
            summary = run(args, log)
        except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
            print(f"FAILED after {time.monotonic()-start:.1f}s: {str(error)[:900]}", file=sys.stderr)
            return 1
        print(f"{summary} in {time.monotonic()-start:.1f}s")
    return 0


if __name__ == "__main__":
    sys.exit(main())
