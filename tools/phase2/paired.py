"""Paired full-profile fixture timings on macOS. This is a smoke benchmark."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

from languages import cases
from updates import environment, run


def timed(host, env, common, args, usage):
    before = time.monotonic_ns()
    output = run(env, "/usr/bin/time", "-l", "-o", usage, host, *args, *common)
    elapsed = (time.monotonic_ns() - before) / 1e6
    rss = re.search(r"(\d+)\s+maximum resident set size", usage.read_text())
    if not rss:
        raise ValueError("expected macOS time -l output")
    return output, dict(ms=round(elapsed, 3), rss_bytes=int(rss[1]))


def exercise(task):
    binary, trial, item = task
    family, language, name, source, edit, _ = item
    host = binary / "entire-graph"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "ledger"
        env = environment(binary / "standalone-graph", root)
        run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)
        for folder in ("original", "control"):
            (repo / folder).mkdir()
            (repo / folder / name).write_bytes(source)
        common = ["--repo", repo, "--workers", "2", "--profile", "full"]
        order = ("off", family) if trial % 2 == 0 else (family, "off")
        records = {}
        for step, data in (("base", source), ("edit", edit)):
            (repo / "original" / name).write_bytes(data)
            run(env, "git", "-C", repo, "add", "-f", ".")
            run(env, "git", "-C", repo, "commit", "-qm", step)
            head = run(env, "git", "-C", repo, "log", "-1", "--format=%H %T").decode().split()
            records[step] = {}
            for route in order:
                config = dict(env, ENTIRE_GRAPH_NEXT=route, ENTIRE_PLUGIN_DATA_DIR=str(root / route))
                opts = [*common, "--cache-dir", root / ("cache-" + route)]
                out, cost = timed(host, config, opts, ["index", "--head", "--format", "json"], root/"usage")
                meta = json.loads(out)
                if [meta["commit"],meta["tree"]] != head or meta["index_cache_hit"]:
                    raise ValueError(f"{language} {step} hit an unexpected tree")
                cost.update(tree=head[1], reused=meta["files_reused"], resolved=meta["files_resolved"],
                            fallback=meta.get("resolution_fallback", False))
                records[step][route] = cost
        # Verify both edit replays without including verification in the timings.
        for route in order:
            config = dict(env, ENTIRE_GRAPH_NEXT=route, ENTIRE_PLUGIN_DATA_DIR=str(root / route))
            snap = ["snapshot","--format","ndjson",*common]
            replay = subprocess.run([host,*snap,"--progress","--cache-dir",root/("cache-"+route)],
                                    env=config,capture_output=True,check=True)
            fresh = run(config, host,*snap,"--no-cache")
            records["edit"][route].update(
                replay_hit=b"phase=cache-hit source=index" in replay.stderr,
                update_equal=replay.stdout == fresh,
                digest=hashlib.sha256(fresh).hexdigest())
        return dict(language=language, family=family, trial=trial, order=order, **records)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--language", action="append")
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--trials", type=int, default=2)
    args = parser.parse_args()
    items = [c for c in cases() if not args.language or c[1] in args.language]
    if args.trials < 1 or not items or args.language and set(args.language)-{x[1] for x in items}:
        parser.error("check language and trial selection")
    tasks = ((args.bin_dir.resolve(), i, item) for i in range(args.trials) for item in items)
    ok = True
    with ThreadPoolExecutor(args.jobs) as pool:
        for row in pool.map(exercise, tasks):
            print(json.dumps(row),flush=True)
            ok &= all(x["replay_hit"] and x["update_equal"] for x in row["edit"].values())
    return int(not ok)


if __name__ == "__main__":
    raise SystemExit(main())
