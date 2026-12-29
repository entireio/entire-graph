"""Offline phase 2 pilot on a pinned Gin tree and three one-file edits."""
import argparse
import hashlib
import json
from itertools import zip_longest
from pathlib import Path
import subprocess
import tempfile

from provider import compare_provider
from updates import environment, index_and_replay, run

PIN = "9c081de9cdd1948f521d47d170d18cbc2981c33a"
HERE = Path(__file__).resolve().parent


def fingerprint(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def revisions(env, original, repo):
    """Use a private object database and index. Never check out the target."""
    objects = run(env, "git", "-C", original, "rev-parse", "--path-format=absolute",
                  "--git-path", "objects").rstrip(b"\n")
    if b"\n" in objects:
        raise ValueError("alternate object path contains newline")
    run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)
    (repo / ".git/objects/info/alternates").write_bytes(objects + b"\n")

    def git(*cmd, data=None):
        return run(env, "git", "-C", repo, *cmd, data=data)

    source = git("show", PIN + ":path.go")
    renamed = source.replace(b"bufApp(", b"pilotAppend(")
    added = source + b"\nfunc pilotClean(p string) string { return cleanPath(p) }\n"
    git("read-tree", PIN)
    commit = PIN
    trees = {}
    for step, text in (("original", source), ("rename", renamed),
                       ("revert", source), ("addition", added)):
        if step != "original":
            blob = git("hash-object", "-w", "--stdin", data=text).strip()
            git("update-index", "--cacheinfo", "100644", blob, "path.go")
            tree = git("write-tree").strip()
            commit = git("commit-tree", tree, "-p", commit, "-m", step).decode().strip()
        git("update-ref", "--no-deref", "HEAD", commit)
        tree = git("rev-parse", "HEAD^{tree}").decode().strip()
        if (step == "revert" and tree != trees["original"]) or (
                step != "revert" and tree in trees.values()):
            raise ValueError(f"unexpected tree at {step}")
        trees[step] = tree
        yield step, commit, tree, text


def edges(stream):
    # The public schema groups multiple call sites under one relation.
    names = {}
    result = []
    for row in map(json.loads, stream.splitlines()):
        if row.get("record_type") == "symbol" and row["file_path"] == "path.go":
            names[row["id"]] = row["name"]
        if row.get("type") == "CALLS" and row["from_id"] in names and row["to_id"] in names:
            result.append([names[row["from_id"]], names[row["to_id"]]])
    return result


def compare(env, host, core, repo, root, oracle, step, commit, tree, source):
    common = ["--repo", repo, "--workers", "4", "--profile", "full"]

    def snapshot(route, *options):
        stream = run(dict(env, ENTIRE_GRAPH_NEXT=route), host, "snapshot", "--format",
                     "ndjson", *common, *options)
        header = json.loads(stream.split(b"\n", 1)[0])
        if (header["commit"], header["tree"]) != (commit, tree):
            raise ValueError(f"wrong revision at {step}")
        if json.loads(stream.rstrip().rsplit(b"\n", 1)[-1])["record_type"] != "summary":
            raise ValueError("incomplete snapshot")
        return stream

    old = snapshot("off", "--no-cache")
    repeat = snapshot("off", "--no-cache")
    if old != repeat:
        raise ValueError(f"unstable old reference at {step}")
    selected = snapshot("go", "--no-cache")
    work = root / step
    work.mkdir()
    provider = compare_provider(host, core, repo, work, "go", env)
    cache = ["--cache-dir", root / "old-cache"]
    index = json.loads(run(dict(env, ENTIRE_GRAPH_NEXT="off"), host, "index",
                           "--head", "--format", "json", *common, *cache))
    cached = snapshot("off", *cache)
    routed, replay = index_and_replay(dict(env, ENTIRE_GRAPH_NEXT="go"), host, common,
                                      root / "go-cache", commit, tree)
    calls = json.loads(run(env, oracle, data=source))
    # Only project the compiler reference to endpoints. Never deduplicate engine rows.
    expected = list(dict.fromkeys((c["from"], c["to"]) for c in calls))
    expected = [list(pair) for pair in expected]
    public = {"old": old, "repeat": repeat, "go": selected, "old_cached": cached,
              "go_index": replay}
    differences = {}
    for name, stream in public.items():
        if stream != old:
            pairs = zip_longest(old.splitlines(keepends=True), stream.splitlines(keepends=True))
            differences[name] = next(i for i, (a, b) in enumerate(pairs, 1) if a != b)
    return {
        "first_public_difference": differences,
        "step": step, "commit": commit, "tree": tree, "provider": provider,
        "public": {k: {"sha256": hashlib.sha256(v).hexdigest(), "rows": v.count(b"\n")}
                   for k, v in public.items()},
        "production_index": {k: index.get(k) for k in
                             ("index_cache_hit", "files_reused", "files_resolved")},
        "routed_update": routed, "go_types": calls, "endpoints": edges(selected),
        "ok": (not differences and provider["stable"] and provider["agree"]
               and (step not in ("rename", "addition") or
                    (not routed["index_cache_hit"] and routed["files_reused"] > 0
                     and "path.go" in routed["misses"]))
               and provider["route_verified"] and provider["selected_files"] > 0
               and bool(calls) and edges(selected) == expected),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path, help="local Gin clone containing the pinned commit")
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    args = parser.parse_args()
    host = args.bin_dir.resolve() / "entire-graph"
    core = args.bin_dir.resolve() / "standalone-graph"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "gin-gonic_gin"
        env = environment(core, root)
        oracle = root / "reference"
        run(env, "go", "build", "-o", oracle, HERE / "go_reference.go")
        builds = {"host": fingerprint(host), "core": fingerprint(core),
                  "go": run(env, "go", "version").decode().strip()}
        success = True
        for revision in revisions(env, args.repo.resolve(), repo):
            record = compare(env, host, core, repo, root, oracle, *revision)
            record["builds"] = builds
            print(json.dumps(record), flush=True)
            success &= record["ok"]
        return 0 if success else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except subprocess.CalledProcessError as exc:
        raise SystemExit((exc.stderr or b"").decode(errors="replace") or str(exc)) from exc
