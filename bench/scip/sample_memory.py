#!/usr/bin/env python3
"""Observe concurrent host/companion RSS in separate full SCIP exports."""
import argparse
import hashlib
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

from compare import COMMANDS, build_order, check_result


def memory(pid):
    # Only retain the host and its direct Rust companion. Avoid a PID race
    # between listing children and looking up their resident sizes.
    table = subprocess.check_output(["ps", "-ax", "-o", "pid=,ppid=,rss=,comm="])
    host, companion = 0, 0
    for line in table.splitlines():
        fields = line.split(None, 3)
        if len(fields) == 4:
            child, parent, rss, command = fields
            if int(child) == pid:
                host = int(rss)
            # Linux comm may expose only the first 15 bytes of the executable name.
            if int(parent) == pid and command.rsplit(b"/", 1)[-1] in (b"standalone-graph", b"standalone-grap"):
                companion = int(rss)
    return host, companion


def sample(repo, build, label, env):
    cmd = [build / "entire-graph", *COMMANDS["scip"], "--repo", "."]
    env = dict(env, ENTIRE_GRAPH_RUST_BINARY=str(build / "standalone-graph"))
    observations = []
    with tempfile.TemporaryFile() as err:
        start = time.monotonic()
        with subprocess.Popen(cmd, cwd=repo, stdout=subprocess.DEVNULL, stderr=err, env=env) as proc:
            while proc.poll() is None:
                snapshot = time.monotonic()
                host, companion = memory(proc.pid)
                if host:
                    observations.append((snapshot - start, host, companion))
                try:
                    proc.wait(timeout=.05)
                except subprocess.TimeoutExpired:
                    continue
            elapsed = time.monotonic() - start
        err.seek(0)
        if proc.returncode:
            raise RuntimeError(err.read())
        check_result("scip", json.load(err), label)
    active = [t for t, _, child in observations if child]
    if len(active) < 2:
        raise ValueError("too few simultaneous host and companion observations")
    times = [0] + [t for t, _, _ in observations] + [elapsed]
    return dict(build=label, samples=len(observations), active_samples=len(active),
                max_gap_ms=round(max(b - a for a, b in zip(times, times[1:])) * 1000),
                first_seen_ms=round(active[0] * 1000), last_seen_ms=round(active[-1] * 1000),
                elapsed_ms=round(elapsed * 1000), host_kib=max(h for _, h, _ in observations),
                companion_kib=max(c for _, _, c in observations),
                combined_kib=max(h + c for _, h, c in observations))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--medium-run", type=Path, required=True)
    args = parser.parse_args()
    root = args.medium_run.resolve()
    repo = root / "fixture"
    env = dict(HOME=str(root / "home"), PATH=os.environ["PATH"], GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CONFIG_SYSTEM=os.devnull, GIT_NO_LAZY_FETCH="1", ENTIRE_GRAPH_ENGINE="rust",
               ENTIRE_GRAPH_SEARCH_STORE="1", GOMAXPROCS="4", LANG="C", TZ="UTC")
    builds = dict(before=args.before.resolve(), after=args.after.resolve())
    manifest = json.loads((root / "manifest.json").read_text())
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, env=env).decode().strip()
    if not manifest["medium"] or manifest["commit"] != commit:
        parser.error("expected a completed medium fixture")
    subprocess.run(["git", "diff", "--exit-code", "HEAD"], cwd=repo, env=env, check=True)
    for label, directory in builds.items():
        for name in ("entire-graph", "standalone-graph"):
            if hashlib.sha256((directory / name).read_bytes()).hexdigest() != manifest["builds"][label][name]:
                parser.error(f"{label} {name} differs from benchmark build")
    for i in range(4):
        for label in build_order(i, medium=True):
            print(json.dumps(sample(repo, builds[label], label, env)), flush=True)


if __name__ == "__main__":
    main()
