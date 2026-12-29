"""Check routed index reuse across all registered languages when only Go changes."""
import argparse
import hashlib
from itertools import zip_longest
import json
from pathlib import Path
import subprocess
import tempfile

from languages import cases
from updates import environment, index_and_replay, run


def verify(step, expected, replay, fresh):
    if replay != fresh:
        pairs = zip_longest(replay.splitlines(keepends=True), fresh.splitlines(keepends=True))
        line = next(i for i, (cached, new) in enumerate(pairs, 1) if cached != new)
        raise ValueError(f"{step} ordered replay differs at row {line}")
    rows = list(map(json.loads, replay.splitlines()))
    files = [(r["path"], r["language"]) for r in rows if r.get("record_type") == "file"]
    if sorted(files) != sorted(expected.items()):
        missing = sorted(set(expected.items()) - set(files))
        extra = sorted(set(files) - set(expected.items()))
        raise ValueError(f"{step} got {len(files)} files, missing {missing}, unexpected {extra}")
    if rows[-1].get("record_type") != "summary" or rows[-1].get("partial_failures"):
        raise ValueError(f"{step} missing summary or partial failures: {rows[-1]}")
    return len(rows)


def registered(capabilities):
    matrix = list(cases())
    languages = {case[1] for case in matrix}
    supported = set(capabilities["semantic_languages"])
    if missing := supported - languages:
        raise ValueError(f"uncovered semantic languages: {sorted(missing)}")
    return matrix, dict(registry_only=sorted(languages - supported))


def exercise(bin_dir, profile, inputs=registered):
    host = bin_dir / "entire-graph"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "mixed"
        env = environment(bin_dir / "standalone-graph", root)
        env["ENTIRE_GRAPH_NEXT"] = "all"
        common = ["--repo", repo, "--workers", "2", "--profile", profile]
        run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)

        def git(*args):
            return run(env, "git", "-C", repo, *args).decode().strip()

        # Distinct directories isolate the two .m dialects and repeated basenames.
        capabilities = json.loads(run(env, host, "capabilities", "--json"))
        matrix, metadata = inputs(capabilities)
        expected = {}
        for i, (family, language, name, original, edit, unseen) in enumerate(matrix):
            path = f"{family}/{i:02d}/{name}"
            if language is not None:  # Inventory may include paths that must stay excluded.
                expected[path] = language
            (repo / path).parent.mkdir(parents=True)
            (repo / path).write_bytes(original)
            if language == "Go":
                changed = path
                revisions = (("original", original), ("edit", edit),
                             ("revert", original), ("unseen", unseen))
        languages = set(expected.values())
        if len(languages) != len(expected) or "Go" not in languages:
            raise ValueError("expected one fixture per language, including Go")

        steps = {}
        git("add", "--force", ".")
        for step, source in revisions:
            if step != "original":
                (repo / changed).write_bytes(source)
                git("add", "--force", "--", changed)
                if git("diff", "--cached", "--name-only") != changed:
                    raise ValueError(f"{step} expected only {changed} to change")
            git("commit", "-q", "-m", step)
            commit, tree = git("log", "-1", "--format=%H %T").split()
            if step == "revert":
                if tree != steps["original"]["tree"]:
                    raise ValueError("revert did not restore the original tree")
            elif any(s["tree"] == tree for s in steps.values()):
                raise ValueError(f"{step} unexpectedly reused an earlier tree")

            stats, replay = index_and_replay(env, host, common, root / "cache", commit, tree)
            if step in ("edit", "unseen") and (
                    stats["index_cache_hit"] or stats["files_reused"] != len(expected) - 1):
                raise ValueError(f"{step} expected {len(expected) - 1} unchanged files reused, got {stats}")
            fresh = run(env, host, "snapshot", "--format", "ndjson", "--no-cache", *common)
            count = verify(step, expected, replay, fresh)
            steps[step] = dict(stats, commit=commit, tree=tree, rows=count,
                               sha256=hashlib.sha256(replay).hexdigest())
        return dict(changed=changed, languages=sorted(languages), steps=steps, **metadata)


def main(inputs=registered, description=__doc__):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--profile", choices=("full", "fast", "syntax-only"), default="full")
    args = parser.parse_args()
    result = dict(profile=args.profile, route="all")
    try:
        result.update(exercise(args.bin_dir.resolve(), args.profile, inputs))
    except (ValueError, OSError, subprocess.CalledProcessError) as exc:
        result["error"] = str(exc)
        if isinstance(exc, subprocess.CalledProcessError):
            result["stderr"] = (exc.stderr or b"").decode(errors="replace")[-800:]
    print(json.dumps(result))
    return int("error" in result)


if __name__ == "__main__":
    raise SystemExit(main())
