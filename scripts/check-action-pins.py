#!/usr/bin/env python3
"""Fail when a GitHub Actions step uses an action that is not pinned by commit.

A tag or branch can be moved to different code after review; a 40-character
commit SHA cannot. Every `uses:` in .github/workflows and .github/actions must
name a local action (`./...`), a digest-pinned container
(`docker://...@sha256:...`), or `owner/repo[/path]@<commit SHA>`. Keep the
release tag as a trailing comment (`@<sha> # v1.2.3`) so Dependabot can update
it.

Usage: check-action-pins.py [repository root]
"""
from pathlib import Path
import re
import sys


USES = re.compile(r"""^\s*(?:-\s+)?uses:\s*["']?([^"'\s#]+)""")
REMOTE = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+(?:/[^@\s]+)?@[0-9a-f]{40}")
DOCKER = re.compile(r"docker://[^@\s]+@sha256:[0-9a-f]{64}")


def problems(root):
    found = []
    github = root / ".github"
    files = sorted(
        path
        for directory in ("workflows", "actions")
        for pattern in ("*.yml", "*.yaml")
        for path in (github / directory).rglob(pattern)
    )
    for path in files:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            match = USES.match(line)
            if not match:
                continue
            ref = match.group(1)
            if ref.startswith("./") or REMOTE.fullmatch(ref) or DOCKER.fullmatch(ref):
                continue
            found.append(f"{path.relative_to(root)}:{number}: {ref} is not pinned to a commit SHA")
    return found


def main():
    root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parents[1])
    found = problems(root.resolve())
    if found:
        sys.exit("\n".join(found))


if __name__ == "__main__":
    main()
