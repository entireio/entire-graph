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
        print(data["commit"], "force" if flags else "index", "ms",
              {k: round(v, 2) for k, v in data["phase_timings_ms"].items()}, flush=True)
        print(data["store_publication"], flush=True)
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
        delta = result["store_publication"]
        full = forced["store_publication"]
        if delta["mode"] != "incremental" or full["mode"] != "full":
            raise RuntimeError(f"{branch} unexpected store publication modes")
        if not delta["records_kept"] or (
            delta["records_written"] + delta["records_kept"] != full["records_written"]
        ):
            raise RuntimeError(f"{branch} inconsistent store record counts")
        misses = result["files_not_reused"]
        for miss in misses:
            print("  ", miss["path"], miss["reason"])
        if result["files_reused"] + len(misses) != result["counts"]["files"]:
            raise RuntimeError(f"{branch} incomplete reuse report")
        if forced["files_reused"] or not result["files_reused"]:
            raise RuntimeError(f"{branch} unexpected reuse counts")
        if saved != entry.read_bytes():
            raise RuntimeError(f"{branch} snapshot differs from --force")
        if result["resolution_fallback"] or result["files_resolved"] >= result["counts"]["parsed_files"]:
            raise RuntimeError(f"{branch} did not reuse resolution")
        if not forced["resolution_fallback"] or forced["files_resolved"] != forced["counts"]["parsed_files"]:
            raise RuntimeError(f"{branch} forced build reused resolution")
        ms = result["index_latency_ms"]
        passed &= ms < limit
        print(f"{branch} {ms} ms, reused {result['files_reused']} of "
              f"{result['counts']['parsed_files']}, "
              f"resolved {result['files_resolved']}, identical snapshot", flush=True)
        if branch == "edit":
            store_ms = result["phase_timings_ms"]["store_publication"]
            store_limit = forced["phase_timings_ms"]["store_publication"] / 5
            print(f"store publication {store_ms:.2f} ms, target < {store_limit:.2f} ms")
            passed &= store_ms < store_limit
    return passed


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        if not benchmark(Path(tmp)):
            raise SystemExit("Incremental indexing exceeded the time target")
