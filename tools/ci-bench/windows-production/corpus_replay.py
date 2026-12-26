#!/usr/bin/env python3
"""Require that a target's test run replayed the fixture corpus.

The corpus shards (TestCorpus00..15 in internal/corpus) skip rather than fail
under -race or with ENTIRE_GRAPH_SKIP_CORPUS, and the coverage verifier counts a
skip as a successful terminal. This check reads the same shard and non-heavy
event streams and requires every corpus shard to have passed, not skipped, with
at least one fixture subtest passing in each. Inside each shard the test itself
(under CI=true) requires that it replayed every fixture assigned to it.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Iterable

PACKAGE = "github.com/entireio/entire-graph/internal/corpus"
SHARDS = [f"TestCorpus{index:02d}" for index in range(16)]


# The streams the coverage verifier reads; per-package copies beside them repeat
# the same events.
EVENT_FILES = ("shard-events.jsonl", "other-events.jsonl")


def events(roots: Iterable[Path]) -> Iterable[dict]:
    for root in roots:
        if not root.is_dir():
            continue
        for path in sorted(p for name in EVENT_FILES for p in root.rglob(name)):
            with path.open(encoding="utf-8", errors="replace") as handle:
                for line in handle:
                    try:
                        event = json.loads(line)
                    except ValueError:
                        continue
                    if isinstance(event, dict):
                        yield event


def check(stream: Iterable[dict]) -> list[str]:
    terminals: dict[str, list[str]] = {name: [] for name in SHARDS}
    passed_fixtures: dict[str, int] = {name: 0 for name in SHARDS}
    for event in stream:
        if event.get("Package") != PACKAGE:
            continue
        test, action = event.get("Test") or "", event.get("Action")
        root, _, subtest = test.partition("/")
        if root not in terminals or action not in ("pass", "fail", "skip"):
            continue
        if subtest:
            if action == "pass":
                passed_fixtures[root] += 1
        else:
            terminals[root].append(action)
    failures = []
    for name in SHARDS:
        if terminals[name] != ["pass"]:
            failures.append(f"{name}: top-level outcome {terminals[name] or 'missing'}, want exactly one pass")
        elif passed_fixtures[name] == 0:
            failures.append(f"{name}: passed without replaying a fixture")
    return failures


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--shard-results", type=Path, required=True)
    parser.add_argument("--other-results", type=Path, required=True)
    args = parser.parse_args(argv)
    failures = check(events([args.shard_results, args.other_results]))
    for failure in failures:
        print(f"FAIL: {failure}", file=sys.stderr)
    if failures:
        print("The fixture corpus was not replayed in this run.", file=sys.stderr)
        return 1
    print(f"The fixture corpus was replayed: all {len(SHARDS)} shards passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
