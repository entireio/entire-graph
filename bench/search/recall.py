#!/usr/bin/env python3
"""Measure function recall on pinned sources without hand-written relevance labels."""

import argparse
from collections import defaultdict
from contextlib import suppress
import hashlib
from itertools import groupby
import json
import os
from pathlib import Path
import re
import signal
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
    # Compact results omit signatures. Require one only at a shared location.
    signature: str = ""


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


# The command runs one subprocess at a time. Defer termination until the
# child is reaped and the temporary directories have unwound.
_active = None
_terminating = False


def stop_child(child):
    if child.returncode is not None:
        return
    with suppress(ProcessLookupError):
        if os.name == "posix":
            os.killpg(child.pid, signal.SIGKILL)
        else:
            child.kill()


def terminate(signum, frame):
    global _terminating
    if _terminating:
        return
    _terminating = True
    if _active is not None:
        stop_child(_active)


def run(cwd, env, *args, ok=(0,), binary=False):
    global _active
    if _terminating:
        raise SystemExit(128 + signal.SIGTERM)
    with subprocess.Popen(args, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          start_new_session=os.name == "posix") as child:
        _active = child
        try:
            if _terminating:  # The signal may have arrived during process creation.
                raise SystemExit(128 + signal.SIGTERM)
            stdout, stderr = child.communicate()
        except BaseException:
            stop_child(child)
            child.wait()
            raise
        finally:
            _active = None
    if _terminating:
        raise SystemExit(128 + signal.SIGTERM)
    if child.returncode not in ok:
        raise RuntimeError(f"{Path(args[0]).name} {args[1]} failed ({child.returncode}): "
                           f"{stderr.decode('utf-8', errors='replace').strip()}")
    return stdout if binary else stdout.decode("utf-8")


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


def test_declaration(record):
    name = record["name"]
    signature = record.get("signature", "")
    if record["language"] == "Go":
        return (record["file_path"].endswith("_test.go") and record["kind"] == "function"
                and name.startswith("Test") and not name[4:5].islower()
                and re.fullmatch(rf"func\s+{re.escape(name)}\s*\(\s*(?:\w+\s*)?"
                                 r"\*\s*(?:\w+\s*\.\s*)?T\s*,?\s*\)", signature) is not None)
    if record["language"] == "Python":
        file = Path(record["file_path"]).name
        return name.startswith("test_") and (file.startswith("test_") or file.endswith("_test.py"))
    if record["language"] == "Java":
        # A string argument to another annotation is not a test marker.
        signature = re.sub(r'"(?:\\.|[^"\\])*"', '""', signature)
        return (record["kind"] == "method"
                and re.search(r"(?:^|\s)@(?:[\w$]+\.)*Test(?=[\s(]|$)", signature) is not None)
    return False


def location(symbol):
    return Target(symbol["file_path"], symbol["kind"], symbol["start_line"],
                  symbol.get("qualified_name") or symbol["name"])


def targets_at(site, declared, selected):
    """Resolve a call or diff against every declaration at this exact location."""
    if not (set(selected) - {""}).issubset(declared):
        return []
    if len(declared) == 1:
        return [site]
    if not declared or not all(declared) or len(set(declared)) != len(declared):
        return []
    if not all(selected):
        # Body changes omit the signature. Only a change to every overload is clear.
        if len(selected) != len(declared):
            return []
        selected = declared
    return [site._replace(signature=s) for s in selected]


def checked_records(records, commit, profile, source):
    header = next(records, None)
    if not header:
        raise ValueError("empty snapshot")
    if header["commit"] != commit or header["profile"] != profile:
        raise ValueError("snapshot does not describe the requested pin and profile")
    for record in records:
        if record["record_type"] == "summary":
            if next(records, None) is not None:
                raise ValueError("records after snapshot summary")
            if failures := record.get("partial_failures"):
                print(f"{source}: {len(failures)} snapshot partial failures", file=sys.stderr)
            return
        yield record
    raise ValueError("incomplete snapshot (no final summary)")


def test_cases(records, corpus, excluded=frozenset()):
    tests, functions = {}, {}
    declarations = defaultdict(list)
    calls = defaultdict(set)
    uncertain = set()
    for record in checked_records(records, corpus.pin, "full", corpus.name):
        kind = record["record_type"]
        if kind == "symbol" and record["language"] == corpus.language and record["kind"] in FUNCTIONS:
            name = record["name"]
            if test_file(record["file_path"]):
                if test_declaration(record):
                    tests[record["id"]] = name
            else:
                site, signature = location(record), record.get("signature", "")
                declarations[site].append(signature)
                functions[record["id"]] = (name, site, signature)
        elif (kind == "relation" and record["type"] in {"CALLS", "ASYNC_CALLS"}
              and record["from_id"] in tests and record["to_id"] in functions):
            caller, callee = record["from_id"], record["to_id"]
            if (record.get("resolution") in {"exact", "package", "import_resolved", "type_inferred"}
                    and record.get("provenance") != "AMBIGUOUS"):
                calls[caller].add(callee)
            elif query := mask(tests[caller], functions[callee][0]):
                uncertain.add(query)

    queries = defaultdict(set)
    for caller, callees in calls.items():
        matches = []
        for callee in callees:
            name, site, signature = functions[callee]
            query = mask(tests[caller], name)
            if query is not None:
                matches.append((query, site, signature))
        if len(matches) != 1:
            uncertain.update(query for query, _, _ in matches)
            continue
        query, site, signature = matches[0]
        targets = targets_at(site, declarations[site], [signature])
        if not targets:
            uncertain.add(query)
        elif query:
            queries[query].update(targets)
    # A known answer must not hide an uncertain one from another test.
    cases = (Case(corpus.pin, query, tuple(targets))
             for query, targets in queries.items() if query not in uncertain and len(targets) == 1)
    return sorted((c for c in cases if not c.excluded(excluded)),
                  key=lambda c: hashlib.sha256(c.query.encode()).digest())[:SAMPLE]


def commit_case(diff, parent, commit, subject, symbols):
    if (diff["base"], diff["head"]) != (parent, commit):
        raise ValueError("diff revisions do not match the requested commit and parent")
    changes = defaultdict(list)
    for file in diff["files"] or []:
        for change in file.get("changes") or []:
            if change["kind"] in FUNCTIONS and change["type"] != "removed":
                site = Target(file["path"], change["kind"], change["after_start_line"],
                              change["name"])
                changes[site].append(change.get("new_signature", ""))
    if not changes:
        return None
    declarations = defaultdict(list)
    for symbol in symbols:
        if symbol["kind"] in FUNCTIONS and (site := location(symbol)) in changes:
            declarations[site].append(symbol.get("signature", ""))
    targets = set()
    for site, selected in changes.items():
        resolved = targets_at(site, declarations[site], selected)
        if not resolved:
            # Never improve recall by dropping the uncertain part of the answer.
            print(f"{commit}: skipping subject with uncertain declarations", file=sys.stderr)
            return None
        targets.update(resolved)
    return Case(commit, subject, tuple(sorted(targets)))


def select_revision(repo, env, commit):
    # Graph reads the root policy from disk even for committed-tree commands.
    # Read only a regular, bounded blob. Never check out code or follow a link.
    run(repo, env, "git", "update-ref", "--no-deref", "HEAD", commit)
    entry = run(repo, env, "git", "ls-tree", "-l", "HEAD", "--", ".graphignore")
    policy = repo / ".graphignore"
    policy.unlink(missing_ok=True)
    if entry:
        mode, kind, oid, size, _ = entry.split()
        if mode not in {"100644", "100755"} or kind != "blob" or int(size) > 1 << 20:
            raise ValueError(f"{commit}: expected a regular .graphignore of at most 1 MiB")
        with policy.open("xb") as file:
            file.write(run(repo, env, "git", "cat-file", "blob", oid, binary=True))


def revision_symbols(repo, env, labels, commit):
    # Read the same postimage as the diff, including unchanged overloads.
    with tempfile.TemporaryDirectory(dir=repo.parent) as scratch:
        path = Path(scratch) / "symbols.ndjson"
        run(repo, dict(env, XDG_CACHE_HOME=scratch), labels, "symbols",
            "--repo", ".", "--profile", "syntax-only",
            "--format", "ndjson", "--output", path)
        with path.open(encoding="utf-8") as stream:
            yield from checked_records(map(json.loads, stream), commit, "syntax-only",
                                       f"{repo.name} {commit}")


def commit_window(repo, env):
    history = run(repo, env, "git", "log", "-z", "--no-merges", f"--max-count={HISTORY}",
                  "--format=%H%x00%P%x00%s", "HEAD")
    fields = iter(history.removesuffix("\0").split("\0"))
    return zip(fields, fields, fields, strict=True)


def commit_cases(repo, env, labels, excluded):
    cases = []
    for commit, parent, subject in commit_window(repo, env):
        subject = subject.strip()
        if not parent or not subject:
            continue
        select_revision(repo, env, commit)
        diff = json.loads(run(repo, env, labels, "diff", "--repo", ".", "--base", parent,
                              "--head", commit, "--max-seconds", "0", "--json"))
        if warnings := diff.get("warnings"):
            print(f"{repo.name} {commit}: {len(warnings)} diff warnings", file=sys.stderr)
        case = commit_case(diff, parent, commit, subject, revision_symbols(repo, env, labels, commit))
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
        if hit.get("kind") not in FUNCTIONS:
            continue
        line = hit.get("symbol_start_line")
        # Only these compact rows guarantee that start_line is the declaration,
        # not a snippet somewhere in the function body.
        if not line and hit.get("section") in {"related", "covering-test"}:
            line = hit.get("start_line")
        name = hit.get("qualified_name") or hit.get("symbol_name")
        if not line or not name or not hit.get("file_path"):
            continue
        site = Target(hit["file_path"], hit["kind"], line, name)
        ranks.setdefault(site, position)
        if signature := hit.get("signature"):
            ranks.setdefault(site._replace(signature=signature), position)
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
        select_revision(repo, env, commit)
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


def fetch_pin(repo, env, corpus):
    protocol = "https" if corpus.source.startswith("https://") else "file"
    depth = HISTORY + 1
    shallow = repo / ".git" / "shallow"
    previous = set()
    while True:
        run(repo, dict(env, GIT_ALLOW_PROTOCOL=protocol), "git", "fetch", "--quiet",
            "--no-tags", "--no-recurse-submodules", f"--depth={depth}", corpus.source, corpus.pin)
        if run(repo, env, "git", "rev-parse", "FETCH_HEAD").strip() != corpus.pin:
            raise ValueError("clone is not at the requested pin")
        select_revision(repo, env, corpus.pin)
        # Fetch depth counts merges. Git log treats a shallow boundary as a root,
        # even when it is a merge, so deepen until the entire window is clear.
        if not shallow.exists():
            return
        boundary = set(shallow.read_text(encoding="ascii").splitlines())
        if not any(commit in boundary for commit, _, _ in commit_window(repo, env)):
            return
        if boundary == previous:
            raise ValueError("cannot fetch the complete commit window")
        previous = boundary
        depth *= 2


def measure(corpus, graph, labels, scratch, excluded):
    repo = scratch / corpus.name
    env = environment(scratch)
    run(scratch, env, "git", "init", "--quiet", repo)
    fetch_pin(repo, env, corpus)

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
    global _terminating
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
    previous = signal.signal(signal.SIGTERM, terminate)
    try:
        with tempfile.TemporaryDirectory(prefix="graph-recall-") as tmp:
            for corpus in corpora(environment(Path(tmp))):
                with tempfile.TemporaryDirectory(dir=tmp) as scratch:
                    rows.extend(measure(corpus, graph, labels, Path(scratch), excluded))
    finally:
        signal.signal(signal.SIGTERM, previous)
        if _terminating:
            _terminating = False
            if previous == signal.SIG_DFL:
                signal.raise_signal(signal.SIGTERM)
            raise SystemExit(128 + signal.SIGTERM)
    print(json.dumps(rows, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        sys.exit(f"recall: {error}")
