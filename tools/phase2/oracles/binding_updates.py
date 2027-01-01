"""Swap both call targets in one file and compare indexed bindings with the compiler."""
import argparse
import json
from pathlib import Path
import tempfile

if __package__:
    from .bindings import FIXTURES, compiler, digest, environment, projected, run
else:
    from bindings import FIXTURES, compiler, digest, environment, projected, run
from updates import index_and_replay


def redirect(language, sources):
    if language == "Rust":
        path, first, second = "lib.rs", "use east::", "use west::"
    elif language == "TypeScript":
        path, first, second = "main.ts", "'./east'", "'./west'"
    elif language == "Go":
        path, first, second = "main.go", "c East", "c West"
    else:
        path, first, second = next(iter(sources)), "rate(1)", "rate(1.5)"
    source = sources[path]
    if source.count(first) != 1 or source.count(second) != 1 or "@swap@" in source:
        raise ValueError(f"expected a single pair of targets in {path}")
    return path, source.replace(first, "@swap@").replace(second, first).replace("@swap@", second)


def probe(language, binaries):
    reference, sources = FIXTURES[language]
    path, swapped = redirect(language, sources)
    host = binaries / "entire-graph"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "project"
        repo.mkdir()
        env = environment(binaries / "standalone-graph", root)
        env.update(ENTIRE_GRAPH_NEXT="all", GOMAXPROCS="1", GOSUMDB="off",
                   RUSTUP_NO_UPDATE_CHECK="1", CARGO_NET_OFFLINE="true")
        env.pop("NODE_OPTIONS", None)
        env.pop("NODE_PATH", None)

        def git(*args):
            return run(env, "git", "-C", repo, *args).decode().strip()

        def label(symbol):
            if symbol["language"] != language:
                return None
            if symbol["name"] == "rate":
                return f"rate@{symbol['file_path']}:{symbol['start_line']}"
            return symbol["name"]

        git("init", "--template=", "--object-format=sha1", "-q")
        for name, content in sources.items():
            (repo / name).write_text(content)
        common = ["--repo", repo, "--workers", "1", "--profile", "full"]
        steps = {}
        for step, content in (("original", sources[path]), ("swap", swapped)):
            (repo / path).write_text(content)
            git("add", "-f", "--", *sources)
            git("commit", "-qm", step)
            commit, tree = git("log", "-1", "--format=%H %T").split()
            expected, _ = compiler(language, repo, env)
            stats, replay = index_and_replay(env, host, common, root / "cache", commit, tree)
            fresh = run(env, host, "snapshot", "--format", "ndjson", "--no-cache", *common)
            if replay != fresh or stats["index_cache_hit"]:
                raise ValueError(f"{language} {step} unexpected replay or existing index")
            if step == "swap" and stats["files_reused"] != len(sources) - 1:
                raise ValueError(f"unexpected extraction reuse for {language}: {stats}")
            actual = projected(replay, language, {"pickup", "deliver"}, "CALLS", label)
            if sorted(expected) != sorted(actual) or sorted(a for a, _ in actual) != ["deliver", "pickup"]:
                raise ValueError(f"{language} {step} expected {expected}, got {actual}")
            steps[step] = dict(tree=tree, sha256=digest(replay), calls=actual, **stats)
        a, b = (dict(s["calls"]) for s in steps.values())
        if a["pickup"] == a["deliver"] or (a["pickup"], a["deliver"]) != (b["deliver"], b["pickup"]):
            raise ValueError(f"{language} failed to swap bindings")
        return dict(language=language, reference=reference, changed=path, steps=steps)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--language", choices=FIXTURES, action="append")
    args = parser.parse_args()
    for key in dict.fromkeys(args.language or FIXTURES):
        print(json.dumps(probe(key, args.bin_dir.resolve())), flush=True)
