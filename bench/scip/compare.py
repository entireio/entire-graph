#!/usr/bin/env python3
"""Compare two local Rust-backed CLI builds on pinned agent and SCIP workloads."""
import argparse
import hashlib
import json
import math
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# The same sources as the pre-implementation branch, from a commit on main.
PIN = "99c926c124d43453f87af5a552eb99d45926a229"
FILES = (
    "internal/cli/callsite.go", "internal/cli/neighbors.go", "internal/cli/impact.go",
    "rust/graph-core/src/shared/relations.rs", "rust/graph-core/src/edges/full_calls.rs",
    "rust/graph-core/src/edges/full_go.rs",
)
FOCUS = "resolveCallSite"
COMMANDS = {
    "cold_index": ["index", "--head", "--profile", "full"],
    "warm_query": ["query", "--head", "--profile", "full", "--query", FOCUS],
    "warm_def": ["def", FOCUS, "--head"],
    "warm_neighbors": ["neighbors", "--symbol", FOCUS, "--direction", "in", "--head"],
    "warm_impact": ["impact", "--symbol", FOCUS, "--head"],
    "warm_context": ["context", "--task", FOCUS, "--profile", "full"],
    "verified_query": ["query", "--profile", "full", "--query", FOCUS],
    "edited_query": ["query", "--profile", "full", "--query", FOCUS],
    "scip": ["snapshot", "--format", "scip", "--profile", "full"],
}


def fixture(repo, env, medium):
    """Extract tracked blobs only. Never run the benchmark on the developer's checkout."""
    def source(*args):
        return subprocess.check_output(["git", *args], cwd=Path(__file__).resolve().parents[2], env=env)

    files = list(FILES)
    if medium:
        names = source("ls-tree", "-r", "--name-only", PIN, "--", "internal/sem",
                       "rust/graph-core/src/edges").decode().splitlines()
        pattern = r"internal/sem/(search|compact|rust|scip|provider)[^/]*\.go|rust/graph-core/src/edges/[^/]+\.rs"
        extra = [n for n in names if re.fullmatch(pattern, n)
                 and not n.endswith("_test.go") and n not in files]
        files.extend(extra[::2])
    repo.mkdir()
    for name in files:
        target = repo / name
        target.parent.mkdir(exist_ok=True, parents=True)
        target.write_bytes(source("cat-file", "blob", PIN + ":" + name))
    if not medium:
        (repo / "repeated.go").write_text("package repeated\nfunc sink() {}\nfunc repeat() {\n"
                                          + " sink(); sink()\n" * 512 + "}\n")
    for args in (["init", "-q"], ["add", "."],
                 ["-c", "user.name=Performance", "-c", "user.email=perf@example.invalid",
                  "commit", "-qm", "fixture"]):
        subprocess.run(["git", *args], cwd=repo, env=env, check=True)
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, env=env).decode().strip()


def build_order(i, medium):
    # On the small fixture only even rounds run index and SCIP. ABBA gives
    # those commands alternating first builds, and balances the warm commands.
    reverse = i % 2 if medium else i % 4 in (1, 2)
    return ("after", "before") if reverse else ("before", "after")


def schedule(i, medium, focus):
    if focus:
        for name in focus:
            for label in build_order(i, medium=True):
                yield label, name
        return
    for label in build_order(i, medium):
        for name in COMMANDS:
            if not medium and i % 2 and name in ("scip", "cold_index"):
                continue
            yield label, name


def check_result(name, doc, label):
    if doc.get("partial_failures") or doc.get("partial_snapshot"):
        raise ValueError(f"{name} returned a partial graph")
    if name == "scip":
        if not doc.get("emitted_definitions") or not doc.get("emitted_references"):
            raise ValueError("missing SCIP definitions or references")
        if label == "after":
            sites = doc.get("reference_sites") or {}
            languages = sites.get("by_language", {})
            measured = sum(family.get("emitted_references", 0)
                           for entries in languages.values() for family in entries.values())
            if measured != doc["emitted_references"]:
                raise ValueError("missing or inconsistent candidate SCIP reference_sites report")
        return
    if name == "warm_context":
        if not doc.get("symbols"):
            raise ValueError("context did not return symbols")
        return
    expected_hit = name not in ("cold_index", "edited_query")
    hit = doc.get("index_cache_hit", doc.get("stats", {}).get("index_cache_hit"))
    edited = any(w["code"] == "W_WORKTREE_SNAPSHOT" for w in doc.get("warnings") or [])
    if hit is not expected_hit or edited != (name == "edited_query"):
        raise ValueError(f"wrong cache or worktree state for {name}: hit={hit}, edited={edited}")


def response_hash(doc):
    """Remove CLI timing telemetry without removing source, ordering or coverage."""
    for section in (doc, doc.get("stats", {})):
        for key in list(section):
            if key.endswith("_ms"):
                del section[key]
    return hashlib.sha256(json.dumps(doc, sort_keys=True).encode()).hexdigest()


def measure(repo, env, build, cache, name, label, *, arguments=None, inspect=check_result):
    command = [build / "entire-graph", *(arguments or COMMANDS[name]), "--repo", "."]
    if name != "scip":
        command.extend(["--cache-dir", cache])
        if name != "warm_context":
            command.extend(["--format", "json"])
    if name == "cold_index" and cache.exists():
        shutil.rmtree(cache)
    child_env = dict(env, ENTIRE_GRAPH_RUST_BINARY=str(build / "standalone-graph"))
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.perf_counter_ns()
        with subprocess.Popen(command, cwd=repo, stdout=out, stderr=err, env=child_env) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            elapsed = (time.perf_counter_ns() - start) / 1e6
            proc.returncode = os.waitstatus_to_exitcode(status)
        err.seek(0)
        if proc.returncode:
            raise RuntimeError(f"{name} failed: {err.read().decode(errors='replace')}")
        out.seek(0)
        data = out.read()
        doc = json.loads(err.read() if name == "scip" else data)
    diagnostics = inspect(name, doc, label)
    row = dict(name=name, wall_ms=round(elapsed, 3), response_bytes=len(data),
               cpu_ms=round(1000 * (usage.ru_utime + usage.ru_stime), 3),
               load_1m=round(os.getloadavg()[0], 2),
               rss_bytes=usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024))
    if diagnostics:
        row["diagnostics"] = diagnostics
    if name == "scip":
        row.update(references=doc["emitted_references"], definitions=doc["emitted_definitions"])
    else:
        row["response_hash"] = response_hash(doc)
    if name == "cold_index":
        row["store_bytes"] = sum(p.stat().st_size for p in cache.rglob("*.sqlite"))
        row["cache_bytes"] = sum(p.stat().st_size for p in cache.rglob("*") if p.is_file())
        if not row["store_bytes"]:
            raise ValueError("index did not create a store")
    return row


def summary(values):
    median = statistics.median(values)
    mad = statistics.median(abs(x - median) for x in values)
    return dict(n=len(values), median=median, mad=mad,
                p95=sorted(values)[math.ceil(.95 * len(values)) - 1])


def compare(rows):
    metrics, flags = {}, []
    for name in sorted({r["name"] for r in rows}):
        groups = [[r for r in rows if r["name"] == name and r["build"] == b]
                  for b in ("before", "after")]
        if not groups[0] or [r["round"] for r in groups[0]] != [r["round"] for r in groups[1]]:
            raise ValueError(f"unpaired samples for {name}")
        if name != "scip" and any(a["response_hash"] != b["response_hash"]
                                  for a, b in zip(*groups)):
            flags.append(f"{name} response changed")
        metrics[name] = {}
        for key in ("wall_ms", "cpu_ms", "rss_bytes", "response_bytes", "store_bytes", "cache_bytes",
                    "references", "definitions"):
            if key not in groups[0][0]:
                continue
            before, after = [summary([r[key] for r in group]) for group in groups]
            metrics[name][key] = {"before": before, "after": after}
            if name == "scip":
                continue
            if key in ("store_bytes", "cache_bytes") and after["median"] > before["median"]:
                flags.append(f"{name} {key} grew")
            if key not in ("wall_ms", "rss_bytes"):
                continue
            noise = 4 * before["mad"] / before["median"]
            for stat, floor in [("median", .05), ("p95", .15)]:
                if stat == "p95" and key != "wall_ms":
                    continue
                if after[stat] > before[stat] * (1 + max(floor, noise)):
                    flags.append(f"{name} {stat} {key} needs repeat")
    return dict(metrics=metrics, flags=flags)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new output directory")
    parser.add_argument("--medium", action="store_true")
    parser.add_argument("--rounds", type=int)
    parser.add_argument("--focus", nargs="+", choices=COMMANDS,
                        help="repeat each selected command in adjacent pairs every round")
    args = parser.parse_args()
    if args.focus and len(set(args.focus)) != len(args.focus):
        parser.error("duplicate commands in --focus")
    rounds = args.rounds if args.rounds is not None else (4 if args.medium else 12)
    multiple = 2 if args.medium or args.focus else 4
    if rounds < multiple or rounds % multiple or sys.platform not in ("darwin", "linux"):
        parser.error(f"requires a positive multiple of {multiple} rounds and Linux or macOS")
    builds = {"before": args.before.resolve(), "after": args.after.resolve()}
    hashes = {label: {name: hashlib.sha256((root / name).read_bytes()).hexdigest()
                      for name in ("entire-graph", "standalone-graph")} for label, root in builds.items()}
    if hashes["before"] == hashes["after"]:
        parser.error("before and after are identical builds")
    root = args.out.resolve()
    root.mkdir(parents=True)
    home, repo = root / "home", root / "fixture"
    home.mkdir()
    env = dict(HOME=str(home), PATH=os.environ["PATH"], GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CONFIG_SYSTEM=os.devnull, GIT_NO_LAZY_FETCH="1", ENTIRE_GRAPH_ENGINE="rust",
               ENTIRE_GRAPH_SEARCH_STORE="1", GOMAXPROCS="4", LANG="C", TZ="UTC",
               GIT_AUTHOR_DATE="2026-01-01T00:00:00Z", GIT_COMMITTER_DATE="2026-01-01T00:00:00Z")
    commit = fixture(repo, env, args.medium)
    manifest = dict(medium=args.medium, pin=PIN, commit=commit, platform=platform.platform(),
                    cpu=os.cpu_count(), rounds=rounds, builds=hashes, focus=args.focus)
    (root / "manifest.json").write_text(json.dumps(manifest, indent=2))
    edit = repo / ("internal/cli/callsite.go" if args.medium else "repeated.go")
    raw = edit.read_bytes()
    modified = (raw.replace(b"hits := callTokenLines", b"// edit\n\thits := callTokenLines", 1)
                if args.medium else raw.replace(b" sink(); sink()", b" sink()", 1))
    if modified == raw:
        raise ValueError("fixture edit did not apply")
    if args.focus and args.focus[0] != "cold_index" and set(args.focus) != {"scip"}:
        # Prime both stores before the timed pairs in a focused warm run.
        for label, build in builds.items():
            measure(repo, env, build, root / label, "cold_index", label)
    rows = []
    with (root / "runs.ndjson").open("w") as output:
        for i in range(rounds):
            for label, name in schedule(i, args.medium, args.focus):
                if name == "edited_query":
                    edit.write_bytes(modified)
                try:
                    row = measure(repo, env, builds[label], root / label, name, label)
                finally:
                    if name == "edited_query":
                        edit.write_bytes(raw)
                rows.append(dict(row, round=i, build=label))
                print(json.dumps(rows[-1]), file=output, flush=True)
    result = compare(rows)
    (root / "summary.json").write_text(json.dumps(result, indent=2))
    if result["flags"]:
        sys.exit("\n".join(result["flags"]))


if __name__ == "__main__":
    main()
