#!/usr/bin/env python3
"""Prove the per-fixture stream expectations cover what rust-streams.golden did.

Run from the repository root while both forms exist:

    python3 scripts/stream-expectation-coverage.py [BASE_REF]

For every line of internal/sem/testdata/rust-streams.golden (test name,
profile, record count, digest) it requires the expectation
internal/sem/testdata/streams/<test name>/<profile>.ndjson with the same
number of lines, and it requires that no expectation exists without a line.
For the three verbatim streams it requires that the file at BASE_REF
(default origin/main), with the dropped header fields removed, equals the
current file. The digests themselves are checked by the Go tests, which
compare every stream against both forms in the same run.
"""

import json
import pathlib
import subprocess
import sys

SEM = pathlib.Path("internal/sem")
HASHES = SEM / "testdata" / "rust-streams.golden"
STREAMS = SEM / "testdata" / "streams"
VERBATIM = ["provider", "mixed", "vue-helpdesk"]
DROPPED = {
    "capabilities", "commit", "identity_revision", "language_versions",
    "provider", "provider_version", "relation_set", "repo_key", "repo_root",
    "schema_features", "schema_version", "tree",
}


def main() -> int:
    base = sys.argv[1] if len(sys.argv) > 1 else "origin/main"
    failures = []
    expected = {}
    for line in HASHES.read_text().splitlines():
        if not line:
            continue
        name, profile, count, _digest = line.split("\t")
        path = STREAMS.joinpath(*name.split("/"), profile + ".ndjson")
        if path in expected:
            failures.append(f"duplicate hash line for {path}")
        expected[path] = int(count)
    present = {p for p in STREAMS.rglob("*") if p.is_file()}
    for path in sorted(expected.keys() - present):
        failures.append(f"missing expectation {path}")
    for path in sorted(present - expected.keys()):
        failures.append(f"expectation without a hash line {path}")
    for path in sorted(expected.keys() & present):
        lines = path.read_text().count("\n")
        if lines != expected[path]:
            failures.append(f"{path}: {lines} lines, hash file records {expected[path]}")
    for fixture in VERBATIM:
        rel = f"internal/sem/testdata/rust-{fixture}.ndjson.golden"
        old = subprocess.run(["git", "show", f"{base}:{rel}"], check=True,
                             capture_output=True, text=True).stdout
        header, rest = old.split("\n", 1)
        fields = json.loads(header)
        # Go's encoder sorts the top-level map keys, keeps nested values as
        # encoded, and escapes <, > and & like this.
        fields = {k: fields[k] for k in sorted(fields) if k not in DROPPED}
        filtered = json.dumps(fields, separators=(",", ":"), ensure_ascii=False)
        filtered = filtered.replace("<", "\\u003c").replace(">", "\\u003e").replace("&", "\\u0026")
        if filtered + "\n" + rest != pathlib.Path(rel).read_text():
            failures.append(f"{rel} differs from {base} beyond the dropped header fields")
    for failure in failures:
        print(failure)
    print(f"{len(expected)} hash lines, {len(present)} expectations, "
          f"{len(VERBATIM)} verbatim streams checked against {base}: "
          f"{'FAIL' if failures else 'equal coverage'}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
