"""Compare cold full indexes and uncached NDJSON from one and eight workers."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def child_cpu():
    times = os.times()
    return times.children_user + times.children_system


def fixture(repo, env, rules):
    for i in range(3000):
        cases = "".join(f"    case {j}: return value * {100+j} + {i};\n" for j in range(rules))
        (repo / f"rate{i:04}.ts").write_text(
            f"export function rate{i}(zone: number, value: number): number {{\n"
            f"  switch (zone) {{\n{cases}    default: return value;\n  }}\n}}\n"
        )
    # Finish packing before the first measurement. Background maintenance
    # can change the Git metadata during the initial provenance check.
    for args in [
        ["init", "-q"],
        ["add", "."],
        ["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
         "commit", "-qm", "fixture"],
        ["repack", "-adq"],
    ]:
        subprocess.run(["git", "-c", "gc.auto=0", *args], cwd=repo, env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("./entire-graph"))
    parser.add_argument("--baseline", action="store_true",
                        help="use GOMAXPROCS on builds without --workers")
    parser.add_argument("--rules", type=int, default=96, help="switch cases per file")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--hash-runs", type=int, default=10)
    args = parser.parse_args()
    if min(args.rules, args.runs, args.hash_runs) < 1:
        parser.error("rule and run counts must be positive")
    env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
    for key in ("ENTIRE_GRAPH_WORKERS", "ENTIRE_GRAPH_RUST_BINARY", "ENTIRE_GRAPH_ENGINE",
                "ENTIRE_GRAPH_SEARCH_STORE"):
        env.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp).resolve() / "fixture"
        repo.mkdir()
        fixture(repo, env, args.rules)

        def run(workers, command, *flags):
            cmd = [args.binary.resolve(), command, "--repo", repo, "--profile", "full", *flags]
            if not args.baseline:
                cmd.extend(["--workers", str(workers)])
            return subprocess.check_output(cmd, env=dict(
                env, GOMAXPROCS=str(workers if args.baseline else 8)))

        timings = {1: [], 8: []}
        for i in range(args.runs):
            for n in ((1, 8) if i % 2 == 0 else (8, 1)):
                with tempfile.TemporaryDirectory() as cache:
                    before = child_cpu()
                    start = time.monotonic()
                    raw = run(n, "index", "--cache-dir", cache, "--format", "json")
                    elapsed = time.monotonic() - start
                    cpu = child_cpu() - before
                    result = json.loads(raw)
                    if (result["index_cache_hit"] or result["partial_failures"]
                            or result["counts"]["parsed_files"] != 3000
                            or result["counts"]["symbols"] < 3000):
                        raise RuntimeError(raw)
                    usage = f"  cpu={cpu:.3f}s" if os.name == "posix" else ""
                    print(f"workers={n}  wall={elapsed:.3f}s{usage}", flush=True)
                    timings[n].append(elapsed)
        ratio = statistics.median(timings[1]) / statistics.median(timings[8])
        print(f"Median cold index speedup {ratio:.2f}x", flush=True)

        def digest(n):
            data = run(n, "snapshot", "--no-cache", "--format", "ndjson")
            summary = json.loads(data.rstrip().rsplit(b"\n", 1)[-1])
            if (summary["record_type"] != "summary" or summary["partial_failures"]
                    or summary["stats"]["parsed_files"] != 3000
                    or summary["stats"]["symbols"] < 3000):
                raise RuntimeError(summary)
            return hashlib.sha256(data).hexdigest()

        reference = digest(1)
        print(f"Single-worker SHA-256 {reference}", flush=True)
        for i in range(args.hash_runs):
            if digest(8) != reference:
                raise RuntimeError(f"snapshot mismatch on parallel run {i+1}")
            print(f"Snapshot {i+1}/{args.hash_runs} matched", flush=True)
        if not args.baseline and ratio < 3:
            raise SystemExit("Cold index speedup below 3x")


if __name__ == "__main__":
    main()
