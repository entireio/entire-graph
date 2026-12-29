"""Compare a routed index after one-file changes with fresh ordered snapshots."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import hashlib
from itertools import zip_longest
import json
from pathlib import Path
import subprocess
import tempfile

from languages import cases
from updates import environment, index_and_replay, run


def exercise(bin_dir, case, profile, route):
    family, language, name, original, edit, unseen = case
    host = bin_dir / "entire-graph"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "ledger"
        env = environment(bin_dir / "standalone-graph", root)
        env["ENTIRE_GRAPH_NEXT"] = family if route == "family" else route
        common = ["--repo", repo, "--workers", "2", "--profile", profile]
        run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)

        def git(*cmd):
            return run(env, "git", "-C", repo, *cmd).decode().strip()

        # Matching extensions in both directories prove that the selected
        # language is reused as well as freshly extracted in each update.
        for folder in ("fixed", "edited"):
            (repo / folder).mkdir()
        (repo / "fixed" / name).write_bytes(original)
        steps = {}
        for step, source in (("original", original), ("edit", edit),
                             ("revert", original), ("unseen", unseen)):
            (repo / "edited" / name).write_bytes(source)
            git("add", "--force", "fixed", "edited")
            git("commit", "-q", "-m", step)
            commit, tree = git("log", "-1", "--format=%H %T").split()
            seen = tree in {s["tree"] for s in steps.values()}
            if seen != (step == "revert") or (seen and tree != steps["original"]["tree"]):
                raise ValueError(f"unexpected tree at {step}")

            stats, replay = index_and_replay(env, host, common, root / "cache", commit, tree)
            if step in ("edit", "unseen") and (
                    stats["index_cache_hit"] or stats["files_reused"] != 1
                    or stats["misses"] != [f"edited/{name}"]):
                raise ValueError(f"{step} expected one unchanged file reused, got {stats}")
            fresh = run(env, host, "snapshot", "--format", "ndjson", "--no-cache", *common)
            if fresh != replay:
                pairs = zip_longest(fresh.splitlines(keepends=True), replay.splitlines(keepends=True))
                line, a, b = next((i, a, b) for i, (a, b) in enumerate(pairs, 1) if a != b)
                raise ValueError(f"{step} row {line}: fresh {str(a)[:500]}, replay {str(b)[:500]}")
            rows = list(map(json.loads, replay.splitlines()))
            files = {r["path"]: r["language"] for r in rows if r.get("record_type") == "file"}
            expected = {f"{folder}/{name}": language for folder in ("fixed", "edited")}
            if files != expected or rows[-1].get("record_type") != "summary":
                raise ValueError(f"{step} missing inputs or wrong classification: {files}")
            if rows[-1].get("partial_failures"):
                raise ValueError(f"{step} partial failures: {rows[-1]['partial_failures']}")
            steps[step] = dict(stats, commit=commit, tree=tree, rows=len(rows),
                               sha256=hashlib.sha256(replay).hexdigest())
        return steps


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--language", action="append", help="exact language name, repeatable")
    parser.add_argument("--route", choices=("family", "all"), default="family")
    parser.add_argument("--profile", choices=("syntax-only", "fast", "full"), default="full")
    args = parser.parse_args()
    matrix = list(cases())
    unknown = set(args.language or []) - {case[1] for case in matrix}
    if unknown:
        parser.error(f"unknown languages: {unknown}")
    ok = True
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        tasks = {pool.submit(exercise, args.bin_dir.resolve(), case, args.profile, args.route):
                 case[:2] for case in matrix if not args.language or case[1] in args.language}
        for task in as_completed(tasks):
            family, language = tasks[task]
            row = dict(family=family, language=language, profile=args.profile, route=args.route)
            try:
                row["steps"] = task.result()
            except (ValueError, subprocess.CalledProcessError) as exc:
                row["error"] = str(exc)
                if isinstance(exc, subprocess.CalledProcessError):
                    row["stderr"] = (exc.stderr or b"").decode(errors="replace")[-800:]
                ok = False
            print(json.dumps(row), flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
