"""Compare forced full-profile resolution at one and eight workers after mise run build."""

import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / ("entire-graph.exe" if os.name == "nt" else "entire-graph")


def index(cache, workers, commit):
    env = dict(os.environ, GOMAXPROCS=str(workers), ENTIRE_GRAPH_ENGINE="rust")
    env.pop("ENTIRE_GRAPH_RUST_BINARY", None)
    result = json.loads(subprocess.check_output([
        BINARY, "index", "--repo", ROOT, "--head", "--profile", "full",
        "--force", "--cache-dir", cache, "--format", "json",
    ], env=env))
    if result["commit"] != commit or result["index_cache_hit"] or result["files_reused"]:
        raise RuntimeError("expected a forced build of the same commit")
    # The generation marker changes on every publication.
    snapshot, = (p for p in (cache / "search").glob("*/*.json.gz")
                 if not p.name.endswith(".generation.json.gz"))
    digest = hashlib.sha256(snapshot.read_bytes()).hexdigest()
    ms = result["phase_timings_ms"]["resolution"]
    print(f"{workers} workers  {ms:8.2f} ms  {digest}", flush=True)
    return ms, digest


def benchmark(directory):
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    print(f"commit {commit}", flush=True)
    times = {1: [], 8: []}
    reference = None
    for i, workers in enumerate([1, 8, 8, 8, 8, 1, 8, 8, 8, 1, 8, 8, 8]):
        # Each fresh cache must contain the snapshot published by this run.
        with tempfile.TemporaryDirectory(dir=directory) as cache:
            ms, digest = index(Path(cache), workers, commit)
        if reference is None:
            reference = digest
        if digest != reference:
            raise RuntimeError(f"snapshot mismatch on run {i + 1}")
        times[workers].append(ms)
    single, parallel = median(times[1]), median(times[8])
    print(f"Median resolution {single:.2f} ms vs {parallel:.2f} ms, {single / parallel:.2f}x")
    if single < 1.5 * parallel:
        raise SystemExit("Resolution speedup below 1.5x")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        benchmark(tmp)
