#!/usr/bin/env python3
"""Replay the Phase 1 full-profile agent comparison on three pinned local repositories."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

import compare

# The lockfile supplies the source commits. Use only local Git objects.
CASES = {
    "django": ("django/django", "_filter_or_exclude", "django/db/models/query.py",
               "Cannot filter a query once a slice has been taken.", "Cannot filter a query after slicing."),
    "tidb": ("pingcap/tidb", "ParseOneStmt", "pkg/parser/yy_parser.go",
             "if len(stmts) != 1 {", "if 1 != len(stmts) {"),
    "prometheus": ("prometheus/prometheus", "NewEngine", "promql/engine.go",
                   '"Query timings"', '"Query timings benchmark"'),
}
HEAD = tuple(name for name in compare.COMMANDS if name not in ("edited_query", "verified_query", "scip"))
WORKTREE = ("verified_query", "edited_query")
POLICY = ("cold_index", *WORKTREE)


def rounds(smoke=False):
    if smoke:
        for i in range(2):
            yield "prometheus", "screen", i, HEAD + WORKTREE
        return
    for i in range(4):
        for project in CASES:
            yield project, "screen", i, HEAD + (WORKTREE if i < 2 else ())
    for i in (2, 3):
        yield "prometheus", "screen", i, WORKTREE
    for project, batch, count, focus in [
        ("prometheus", "include", 2, POLICY),
        ("tidb", "clean-repeat", 2, ("verified_query",)),
        ("django", "lookup-repeat", 20, ("warm_impact", "warm_context", "warm_neighbors")),
        ("tidb", "lookup-repeat", 20, ("warm_context",)),
        ("prometheus", "edit-repeat", 20, ("edited_query",)),
        ("prometheus", "query-repeat", 12, ("warm_query",)),
        ("prometheus", "subset", 2, POLICY),
        ("tidb", "clean-tail", 20, ("verified_query",)),
        ("prometheus", "subset-repeat", 20, ("cold_index",)),
    ]:
        for i in range(count):
            yield project, batch, i, focus


def checkout(root, env, source, pin):
    root.mkdir()
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, env=env).decode().strip()
    git("init", "-q", "--template=")
    git("fetch", "-q", "--depth=1", "--no-tags", "--no-recurse-submodules", str(source.resolve(strict=True)), pin)
    git("checkout", "-q", "--detach", pin)
    if git("status", "--porcelain") or git("rev-parse", "HEAD") != pin:
        raise ValueError("checkout differs from pin")
    return git("rev-parse", "HEAD^{tree}")


def diagnostics(name, doc, label, pin, tree, path, marker):
    # Real repositories can have partial files or use a fresh worktree snapshot
    # on a clean checkout. Keep those diagnostics in both the rows and hashes.
    stats = doc.get("stats") or {}
    warnings = [w["code"] for w in doc.get("warnings") or []]
    snapshot = "W_WORKTREE_SNAPSHOT" in warnings
    hit = doc.get("index_cache_hit", stats.get("index_cache_hit"))
    if name != "edited_query" and (doc.get("commit"), doc.get("tree")) != (pin, tree):
        raise ValueError("wrong revision")
    if doc.get("partial_snapshot") or "W_SEARCH_STORE_UNAVAILABLE" in warnings:
        raise ValueError("incomplete snapshot or unavailable store")
    if name != "warm_context":
        if doc.get("profile") != "full" or hit is not (name != "cold_index" and not snapshot):
            raise ValueError(f"unexpected profile or cache state: {name}")
        if (name == "edited_query" and not snapshot) or (snapshot and name not in WORKTREE):
            raise ValueError(f"unexpected snapshot: {name}")
    results = [r for r in doc.get("results") or [] if r.get("file_path") == path]
    if name == "edited_query" and not any(marker in r.get("snippet", "") for r in results):
        raise ValueError("edit missing in query result")
    required = {
        "warm_context": doc.get("symbols"),
        "warm_def": [d for d in doc.get("declarations") or [] if d.get("file_path") == path],
        "warm_neighbors": any(m.get("incoming") for m in doc.get("matches") or []),
        "warm_impact": (doc.get("callers") or {}).get("entries"),
        "cold_index": doc.get("counts"),
    }
    if not required.get(name, results) or doc.get("disambiguation_required"):
        raise ValueError(f"empty or ambiguous {name} from {label}")
    return dict(hit=hit, warnings=warnings, partial_files=len(doc.get("partial_failures") or []),
                counts=doc.get("counts"), selected=stats.get("files_indexed"),
                truncated=bool(doc.get("truncated") or doc.get("relations_truncated")),
                snippets_truncated=stats.get("snippets_truncated_by_budget"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--smoke", action="store_true", help="only two paired rounds on Prometheus")
    for opt in ("before", "after", "sources", "out"):
        parser.add_argument("--" + opt, required=True, type=Path)
    args = parser.parse_args()
    builds = dict(before=args.before.resolve(), after=args.after.resolve())
    hashes = {label: [hashlib.sha256((build / name).read_bytes()).hexdigest()
                      for name in ("entire-graph", "standalone-graph")] for label, build in builds.items()}
    if hashes["before"] == hashes["after"]:
        parser.error("identical builds")
    root = args.out.resolve()
    root.mkdir(parents=True)
    pins = json.loads((Path(__file__).resolve().parents[1] / "repos.lock.json").read_text())
    env = dict(HOME=str(root), PATH=os.environ["PATH"], GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CONFIG_SYSTEM=os.devnull, GIT_ALLOW_PROTOCOL="file", GIT_NO_LAZY_FETCH="1",
               ENTIRE_GRAPH_ENGINE="rust", ENTIRE_GRAPH_SEARCH_STORE="1", GOMAXPROCS="4", LANG="C", TZ="UTC")
    projects = ["prometheus"] if args.smoke else list(CASES)
    trees = {p: checkout(root / p, env, args.sources / p, pins[CASES[p][0]]) for p in projects}
    (root / "manifest.json").write_text(json.dumps(dict(builds=hashes, trees=trees,
        commits={p: pins[CASES[p][0]] for p in projects}), indent=2))
    (root / "include").write_text("SECURITY-INSIGHTS.yml\n")
    (root / "ignore").write_text("web/ui/\ntsdb/testdata/20kseries.json\n")
    for project, batch, i, focus in rounds(args.smoke):
        repo = root / project
        source, symbol, path, old, new = CASES[project]
        target = repo / path
        if target.resolve() != target or target.read_bytes().count(old.encode()) != 1:
            raise ValueError("unexpected source for edit")
        raw = target.read_bytes()
        output = root / f"{project}-{batch}"
        output.mkdir(exist_ok=True)
        policy = "subset" if batch.startswith("subset") else "include" if batch == "include" else "default"
        for label, name in compare.schedule(i, True, focus):
            command = [symbol if arg == compare.FOCUS else arg for arg in compare.COMMANDS[name]]
            if name in ("warm_def", "warm_neighbors", "warm_impact"):
                command.extend(["--file", path])
            if policy != "default":
                command.extend(["--include-file", root / "include"])
            if policy == "subset":
                command.extend(["--ignore-file", root / "ignore"])
            cache = root / f"{project}-{policy}-{label}"
            def inspect(command_name, doc, build_label):
                return diagnostics(command_name, doc, build_label, pins[source], trees[project], path, new)
            try:
                if name == "edited_query":
                    target.write_bytes(raw.replace(old.encode(), new.encode(), 1))
                row = compare.measure(repo, env, builds[label], cache, name, label,
                                      arguments=command, inspect=inspect)
            finally:
                if name == "edited_query":
                    target.write_bytes(raw)
            with (output / "runs.ndjson").open("a") as f:
                print(json.dumps(dict(row, round=i, build=label)), file=f)
        result = compare.compare(list(map(json.loads, (output / "runs.ndjson").read_text().splitlines())))
        (output / "summary.json").write_text(json.dumps(result, indent=2))
        print(output.name, i + 1, result["flags"], flush=True)


if __name__ == "__main__":
    main()
