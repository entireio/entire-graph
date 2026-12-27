#!/usr/bin/env python3
"""Measure function recall on pinned sources without hand-written relevance labels."""

import argparse
from collections import defaultdict
import hashlib
from itertools import groupby
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import NamedTuple


ROOT = Path(__file__).resolve().parents[2]
GRAPH_PIN = "8bfe798bf94b692206a96df8112173521ac464b7"
# Resolve these against the lock *at GRAPH_PIN*, even if the current lock changes.
PUBLIC_PINS = {
    "Python": "fada8be1db6479e235d7e06afa057632dbc2adf1",
    "Java": "004e7a4949e08b430e3c8996998ee5a17ff9423a",
}
HISTORY = 128
SAMPLE = 50
CUTOFFS = (10, 40)
FUNCTIONS = {"function", "method"}


class Corpus(NamedTuple):
    name: str
    language: str
    source: str
    pin: str


class Target(NamedTuple):
    """Identity within one commit, shared by snapshot, diff and query JSON."""

    path: str
    kind: str
    line: int
    name: str


class Case(NamedTuple):
    commit: str
    query: str
    targets: tuple[Target, ...]

    def excluded(self, hashes):
        if not hashes:
            return False
        # If one answer is reserved, exclude the whole query, never shrink its gold set.
        values = [self.query, *(re.split(r"::|\.", target.name)[-1] for target in self.targets)]
        return any(hashlib.sha256(" ".join(value.casefold().split()).encode()).hexdigest() in hashes
                   for value in values)


def exclusions(path):
    if path is None:
        return frozenset()
    hashes = frozenset(path.read_text(encoding="ascii").splitlines())
    if not hashes or not all(re.fullmatch("[0-9a-f]{64}", h) for h in hashes):
        raise ValueError("expected one lowercase SHA-256 digest per line in the exclusion file")
    return hashes


def run(cwd, env, *args, ok=(0,)):
    result = subprocess.run(args, cwd=cwd, env=env, capture_output=True, encoding="utf-8")
    if result.returncode not in ok:
        raise RuntimeError(f"{Path(args[0]).name} {args[1]} failed ({result.returncode}): "
                           f"{result.stderr.strip()}")
    return result.stdout


def environment(scratch):
    # No inherited repository selector, credentials, ranking overrides or user caches.
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(scratch),
        "XDG_CACHE_HOME": str(scratch / "cache"),
        "TMPDIR": str(scratch),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_TERMINAL_PROMPT": "0",
        "GIT_ALLOW_PROTOCOL": "file",
        "LC_ALL": "C",
    }
    if companion := os.environ.get("ENTIRE_GRAPH_RUST_BINARY"):
        env["ENTIRE_GRAPH_RUST_BINARY"] = str(Path(companion).resolve())
    return env


def corpora(env):
    lock = json.loads(run(ROOT, env, "git", "show", f"{GRAPH_PIN}:bench/repos.lock.json"))
    sources = [Corpus("graph", "Go", ROOT.as_uri(), GRAPH_PIN)]
    for language, pin in PUBLIC_PINS.items():
        matches = [name for name, revision in lock.items() if revision == pin]
        if len(matches) != 1 or not re.fullmatch(r"[\w.-]+/[\w.-]+", matches[0]):
            raise ValueError(f"expected one valid lock entry for {language} at {pin}")
        source = f"https://github.com/{matches[0]}.git"
        sources.append(Corpus(language.lower(), language, source, pin))
    return sources


def words(name):
    """Split acronym, camel-case and separator boundaries before masking."""
    name = re.sub(r"([A-Z])([A-Z][a-z])", r"\1 \2", name)
    name = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", name)
    return re.findall(r"[^\W_]+", name.casefold())


def mask(test, function):
    tokens = words(test)
    if tokens[:1] == ["test"]:
        tokens = tokens[1:]
    needle = words(function)
    if not needle:
        return None
    # Match whole runs: 'read' must never label a test of 'bread'.
    remaining = []
    for token in tokens:
        remaining.append(token)
        if remaining[-len(needle):] == needle:
            del remaining[-len(needle):]
    return " ".join(remaining) if len(remaining) < len(tokens) else None


def test_file(path):
    file = Path(path)
    return ("tests" in file.parts or "test" in file.parts
            or file.name.startswith("test_")
            or file.name.endswith(("_test.go", "_test.py", "Test.java", "Tests.java")))


def test_cases(records, corpus, excluded=frozenset()):
    header = next(records, None)
    if not header:
        raise ValueError("empty snapshot")
    if header["commit"] != corpus.pin or header["profile"] != "full":
        raise ValueError("snapshot does not describe the requested pin and profile")

    tests, functions = {}, {}
    calls = defaultdict(set)
    for record in records:
        kind = record["record_type"]
        if kind == "summary":
            if next(records, None) is not None:
                raise ValueError("records after snapshot summary")
            if failures := record.get("partial_failures"):
                print(f"{corpus.name}: {len(failures)} snapshot partial failures", file=sys.stderr)
            break
        if kind == "symbol" and record["language"] == corpus.language and record["kind"] in FUNCTIONS:
            name = record["name"]
            if test_file(record["file_path"]):
                if words(name)[:1] == ["test"] or "@Test" in record.get("signature", ""):
                    tests[record["id"]] = name
            else:
                target = Target(record["file_path"], record["kind"], record["start_line"],
                                record["qualified_name"])
                functions[record["id"]] = (name, target)
        elif (kind == "relation" and record["type"] in {"CALLS", "ASYNC_CALLS"}
              and record["from_id"] in tests and record["to_id"] in functions
              and record.get("resolution") in {"exact", "package", "import_resolved", "type_inferred"}
              and record.get("provenance") != "AMBIGUOUS"):
            calls[record["from_id"]].add(record["to_id"])
    else:
        raise ValueError("incomplete snapshot (no final summary)")

    queries = defaultdict(set)
    for caller, callees in calls.items():
        matches = []
        for callee in callees:
            name, target = functions[callee]
            query = mask(tests[caller], name)
            if query is not None:
                matches.append((query, target))
        if len(matches) == 1 and matches[0][0]:
            query, target = matches[0]
            queries[query].add(target)
    # Deduplicate equivalent tests and discard descriptions with conflicting answers.
    cases = (Case(corpus.pin, query, tuple(targets))
             for query, targets in queries.items() if len(targets) == 1)
    return sorted((c for c in cases if not c.excluded(excluded)),
                  key=lambda c: hashlib.sha256(c.query.encode()).digest())[:SAMPLE]


def commit_case(diff, parent, commit, subject):
    if (diff["base"], diff["head"]) != (parent, commit):
        raise ValueError("diff revisions do not match the requested commit and parent")
    targets = set()
    for file in diff["files"] or []:
        for change in file.get("changes") or []:
            if change["kind"] in FUNCTIONS and change["type"] != "removed":
                targets.add(Target(file["path"], change["kind"], change["after_start_line"],
                                   change["name"]))
    if targets:
        return Case(commit, subject, tuple(sorted(targets)))


def commit_cases(repo, env, labels, excluded):
    history = run(repo, env, "git", "log", "-z", "--no-merges", f"--max-count={HISTORY}",
                  "--format=%H%x00%P%x00%s", "HEAD")
    fields = iter(history.removesuffix("\0").split("\0"))
    cases = []
    for commit, parent, subject in zip(fields, fields, fields, strict=True):
        subject = subject.strip()
        if not parent or not subject:
            continue
        diff = json.loads(run(repo, env, labels, "diff", "--repo", ".", "--base", parent,
                              "--head", commit, "--max-seconds", "0", "--json"))
        if warnings := diff.get("warnings"):
            print(f"{repo.name} {commit}: {len(warnings)} diff warnings", file=sys.stderr)
        case = commit_case(diff, parent, commit, subject)
        if case and not case.excluded(excluded):
            cases.append(case)
            if len(cases) == SAMPLE:
                break
    return cases


def recall(case, answer):
    if answer["commit"] != case.commit or answer["profile"] != "full":
        raise ValueError("query ran against the wrong commit or profile")
    if answer["query"] != case.query:
        raise ValueError("response for a different query")
    ranks = {}
    for position, hit in enumerate(answer["results"], start=1):
        if hit.get("kind") in FUNCTIONS:
            target = Target(hit["file_path"], hit["kind"], hit["symbol_start_line"],
                            hit["qualified_name"])
            ranks.setdefault(target, position)
    return [sum(ranks.get(t, k + 1) <= k for t in case.targets) / len(case.targets)
            for k in CUTOFFS]


def evaluate(repo, env, graph, corpus, kind, cases):
    if not cases:
        raise ValueError(f"{corpus.name}: no eligible {kind} cases")
    totals = [0.0] * len(CUTOFFS)
    partial = 0
    for commit, group in groupby(cases, key=lambda case: case.commit):
        # Only the throwaway clone moves. Reuse the pin's index across tests,
        # but release each historical index before building the next.
        run(repo, env, "git", "update-ref", "--no-deref", "HEAD", commit)
        with tempfile.TemporaryDirectory(dir=repo.parent) as cache:
            for case in group:
                answer = json.loads(run(
                    repo, env, graph, "query", "--repo", ".", "--head", "--cache-dir", cache,
                    "--profile", "full", "--index-all-files", "--format", "json",
                    "--top-k", str(max(CUTOFFS)), "--max-context-bytes", "0",
                    f"--query={case.query}", ok=(0, 2),
                ))
                partial += bool(answer["partial_failures"])
                for i, score in enumerate(recall(case, answer)):
                    totals[i] += score
    return {
        "repository": corpus.name, "pin": corpus.pin, "class": kind,
        "queries": len(cases), "cases_sha256": hashlib.sha256(json.dumps(cases).encode()).hexdigest(),
        "queries_with_partial_failures": partial,
        **{f"recall@{k}": total / len(cases) for k, total in zip(CUTOFFS, totals)},
    }


def measure(corpus, graph, labels, scratch, excluded):
    repo = scratch / corpus.name
    env = environment(scratch)
    protocol = "https" if corpus.source.startswith("https://") else "file"
    # Equivalent to clone --revision --no-checkout, including on older Git.
    run(scratch, env, "git", "init", "--quiet", repo)
    run(repo, dict(env, GIT_ALLOW_PROTOCOL=protocol), "git", "fetch", "--quiet",
        "--no-tags", "--no-recurse-submodules", f"--depth={HISTORY + 1}", corpus.source, corpus.pin)
    run(repo, env, "git", "update-ref", "--no-deref", "HEAD", "FETCH_HEAD")
    if run(repo, env, "git", "rev-parse", "HEAD").strip() != corpus.pin:
        raise ValueError("clone is not at the requested pin")

    snapshot = scratch / "snapshot.ndjson"
    run(repo, env, labels, "snapshot", "--repo", ".", "--profile", "full",
        "--format", "ndjson", "--output", snapshot)
    with snapshot.open(encoding="utf-8") as stream:
        tests = test_cases(map(json.loads, stream), corpus, excluded)
    snapshot.unlink()
    test_row = evaluate(repo, env, graph, corpus, "test-name", tests)
    commits = commit_cases(repo, env, labels, excluded)
    return [test_row, evaluate(repo, env, graph, corpus, "commit-subject", commits)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--graph", type=Path, default=ROOT / "entire-graph",
                        help="Graph binary to score (default: ./entire-graph)")
    parser.add_argument("--labels", type=Path, help="fixed Graph binary for labels (default: --graph)")
    parser.add_argument("--exclude-sha256", type=Path,
                        help="file of reserved query and function name digests, one per line")
    args = parser.parse_args()
    excluded = exclusions(args.exclude_sha256)
    graph = args.graph.resolve(strict=True)
    labels = args.labels.resolve(strict=True) if args.labels else graph
    rows = []
    with tempfile.TemporaryDirectory(prefix="graph-recall-") as tmp:
        for corpus in corpora(environment(Path(tmp))):
            with tempfile.TemporaryDirectory(dir=tmp) as scratch:
                rows.extend(measure(corpus, graph, labels, Path(scratch), excluded))
    print(json.dumps(rows, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        sys.exit(f"recall: {error}")
