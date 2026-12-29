"""Compare a routed index after one-file changes with fresh ordered snapshots."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

from languages import cases
from mixed import PROBE_PATH, go_probe, verify, verify_resolution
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
        expected = {f"{folder}/{name}": language for folder in ("fixed", "edited")}
        revisions = [("original", original), ("edit", edit),
                     ("revert", original), ("unseen", unseen)]
        if profile == "full":
            (repo / PROBE_PATH).parent.mkdir()
            (repo / PROBE_PATH).write_bytes(go_probe(1))
            expected[PROBE_PATH] = "Go"
            revisions.append(("body", go_probe(2)))

        steps = {}
        for step, source in revisions:
            changed = PROBE_PATH if step == "body" else f"edited/{name}"
            (repo / changed).write_bytes(source)
            git("add", "--force", ".")
            if step != "original" and git("diff", "--cached", "--name-only") != changed:
                raise ValueError(f"{step} expected only {changed} to change")
            git("commit", "-q", "-m", step)
            commit, tree = git("log", "-1", "--format=%H %T").split()
            seen = tree in {s["tree"] for s in steps.values()}
            if seen != (step == "revert") or (seen and tree != steps["original"]["tree"]):
                raise ValueError(f"unexpected tree at {step}")

            stats, replay = index_and_replay(env, host, common, root / "cache", commit, tree)
            if step in ("edit", "unseen") and (
                    stats["index_cache_hit"] or stats["files_reused"] != len(expected) - 1
                    or changed not in stats["misses"]):
                raise ValueError(f"{step} expected {len(expected) - 1} unchanged files reused, got {stats}")
            if step == "body":
                verify_resolution(stats, len(expected) - 1)
                stats.update(changed=changed, resolution_hits=len(expected) - 1)
            fresh = run(env, host, "snapshot", "--format", "ndjson", "--no-cache", *common)
            count = verify(step, expected, replay, fresh)
            steps[step] = dict(stats, commit=commit, tree=tree, rows=count,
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
