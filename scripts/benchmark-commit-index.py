"""Run after mise run build. Exercise committed index reuse in a disposable clone."""

import json
import os
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / ("entire-graph.exe" if os.name == "nt" else "entire-graph")


def benchmark(directory):
    repo = directory / "repo"
    cache = directory / "cache"

    def git(*args):
        return subprocess.check_output(
            ["git", "-c", "core.hooksPath=" + os.devnull, "-c", "commit.gpgSign=false",
             "-c", "user.name=Graph Benchmark", "-c", "user.email=graph@example.com", *args],
            cwd=directory if args[0] == "clone" else repo, text=True,
        ).strip()

    def index(*flags):
        data = json.loads(subprocess.check_output([
            BINARY, "index", "--repo", repo, "--head", "--profile", "full",
            "--cache-dir", cache, "--format", "json", *flags,
        ]))
        if data["index_cache_hit"] or data["commit"] != git("rev-parse", "HEAD"):
            raise RuntimeError("expected a new tree at the current commit")
        print(data["commit"], flags, data["phase_timings_ms"], flush=True)
        return data

    def snapshots():
        return set((cache / "search").glob("*/*.json.gz"))

    git("clone", "--quiet", "--local", "--no-checkout", str(ROOT), str(repo))
    git("checkout", "--quiet", "--detach", "HEAD")
    base = git("rev-parse", "HEAD")
    cold = index()
    limit = cold["index_latency_ms"] / 4
    print(f"cold {cold['index_latency_ms']} ms, target < {limit:g} ms", flush=True)
    passed = True
    for branch, file in [("edit", "index.go"), ("alternate", "env.go")]:
        git("checkout", "--quiet", "-b", branch, base)
        with (repo / "internal" / "cli" / file).open("a", encoding="utf-8") as source:
            source.write("func benchmarkIndexEdit() int { return 42 }\n")
        git("commit", "--quiet", "-am", branch)
        before = snapshots()
        result = index()
        entry, = snapshots() - before
        saved = entry.read_bytes()
        forced = index("--force")
        if forced["files_reused"] or not result["files_reused"]:
            raise RuntimeError(f"{branch} unexpected reuse counts")
        if saved != entry.read_bytes():
            raise RuntimeError(f"{branch} snapshot differs from --force")
        ms = result["index_latency_ms"]
        print(f"{branch} {ms} ms, reused {result['files_reused']} of "
              f"{result['counts']['parsed_files']}, identical snapshot", flush=True)
        passed &= ms < limit
    return passed


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        if not benchmark(Path(tmp)):
            raise SystemExit("Incremental indexing exceeded the time target")
