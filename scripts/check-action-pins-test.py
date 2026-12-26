#!/usr/bin/env python3
"""Check scripts/check-action-pins.py on sample workflows."""
from pathlib import Path
import subprocess
import sys
import tempfile

SCRIPT = Path(__file__).resolve().parent / "check-action-pins.py"
SHA = "9000827ccba6bdab643e8b6fd33ac0654aef8333"
DIGEST = "sha256:" + "ab" * 32
PINNED = f"actions/checkout@{SHA} # v7.0.1"

CASES = [
    # (expected, name, workflow body)
    ("pass", "block step", f"""
jobs:
  a:
    runs-on: x
    steps:
      - uses: {PINNED}
"""),
    ("pass", "named step", f"""
jobs:
  a:
    steps:
      - name: Check out
        uses: {PINNED}
"""),
    ("pass", "local action", """
jobs:
  a:
    steps:
      - uses: ./.github/actions/setup
"""),
    ("fail", "major tag", """
jobs:
  a:
    steps:
      - uses: actions/download-artifact@v8
"""),
    ("fail", "exact tag", """
jobs:
  a:
    steps:
      - uses: actions/checkout@v7.0.1
"""),
    ("fail", "branch", """
jobs:
  a:
    steps:
      - uses: actions/checkout@main
"""),
    ("fail", "short sha", """
jobs:
  a:
    steps:
      - uses: actions/checkout@3d3c42e # v7.0.1
"""),
    ("fail", "no version comment", f"""
jobs:
  a:
    steps:
      - uses: actions/checkout@{SHA}
"""),
    ("fail", "flow mapping tag", """
jobs:
  a:
    steps:
      - {uses: actions/checkout@v7}
"""),
    ("pass", "flow mapping pinned", f"""
jobs:
  a:
    steps:
      - {{uses: actions/checkout@{SHA}}} # v7.0.1
"""),
    ("fail", "flow sequence of flow mappings", """
jobs:
  a:
    steps: [{run: echo}, {uses: actions/checkout@v7}]
"""),
    ("fail", "double quoted tag", """
jobs:
  a:
    steps:
      - uses: "actions/checkout@v7"
"""),
    ("fail", "single quoted tag", """
jobs:
  a:
    steps:
      - 'uses': 'actions/checkout@v7'
"""),
    ("pass", "quoted pinned", f"""
jobs:
  a:
    steps:
      - uses: "actions/checkout@{SHA}" # v7.0.1
"""),
    ("fail", "alias of a tag", """
x-checkout: &checkout
  uses: actions/checkout@v7
jobs:
  a:
    steps:
      - *checkout
"""),
    ("fail", "merge key of a tag", """
x-checkout: &checkout
  uses: actions/checkout@v7
jobs:
  a:
    steps:
      - <<: *checkout
        with: {fetch-depth: 1}
"""),
    ("pass", "alias of a pin", f"""
x-checkout: &checkout
  uses: {PINNED}
jobs:
  a:
    steps:
      - *checkout
"""),
    ("fail", "reusable workflow by tag", """
jobs:
  a:
    uses: org/repo/.github/workflows/build.yml@v1
"""),
    ("pass", "reusable workflow pinned", f"""
jobs:
  a:
    uses: org/repo/.github/workflows/build.yml@{SHA} # v1.0.0
"""),
    ("pass", "local reusable workflow", """
jobs:
  a:
    uses: ./.github/workflows/build.yml
"""),
    ("fail", "docker uses by tag", """
jobs:
  a:
    steps:
      - uses: docker://alpine:latest
"""),
    ("fail", "docker uses without digest", """
jobs:
  a:
    steps:
      - uses: docker://alpine
"""),
    ("pass", "docker uses by digest", f"""
jobs:
  a:
    steps:
      - uses: docker://alpine@{DIGEST}
"""),
    ("fail", "container by tag", """
jobs:
  a:
    container: rockylinux:8
"""),
    ("pass", "container by digest", f"""
jobs:
  a:
    container: rockylinux:8@{DIGEST}
"""),
    ("fail", "container mapping by tag", """
jobs:
  a:
    container:
      image: rockylinux:8
"""),
    ("pass", "container mapping by digest", f"""
jobs:
  a:
    container: {{image: "rockylinux:8@{DIGEST}"}}
"""),
    ("fail", "service by tag", """
jobs:
  a:
    services:
      db: {image: postgres:16}
"""),
    ("pass", "service by digest", f"""
jobs:
  a:
    services:
      db:
        image: postgres@{DIGEST}
"""),
    ("fail", "matrix container with one tag", f"""
jobs:
  a:
    strategy:
      matrix:
        include:
          - container: rockylinux:8@{DIGEST}
          - container: debian:12
    container: ${{{{ matrix.container }}}}
"""),
    ("pass", "matrix container pinned or absent", f"""
jobs:
  a:
    strategy:
      matrix:
        include:
          - container: rockylinux:8@{DIGEST}
          - os: macos
    container: ${{{{ matrix.container }}}}
"""),
    ("fail", "matrix key never set", """
jobs:
  a:
    container: ${{ matrix.container }}
"""),
    ("fail", "other expression", """
jobs:
  a:
    container: ${{ inputs.image }}
"""),    ("pass", "composite action pinned", f"""
runs:
  using: composite
  steps:
    - uses: {PINNED}
    - uses: ./.github/actions/other
"""),
    ("fail", "composite action on a tag", """
runs:
  using: composite
  steps:
    - uses: actions/cache@v6
"""),
    ("fail", "neither workflow nor action", """
name: nothing
"""),
]


def main():
    failures = 0
    with tempfile.TemporaryDirectory() as tmp:
        for index, (expected, name, body) in enumerate(CASES):
            path = Path(tmp) / f"case{index}.yml"
            path.write_text("on: push\n" + body, encoding="utf-8")
            result = subprocess.run([sys.executable, str(SCRIPT), str(path)],
                                    capture_output=True, text=True)
            got = "pass" if result.returncode == 0 else "fail"
            if got != expected:
                failures += 1
                print(f"check-action-pins test: {name}: expected {expected}, got {got}\n"
                      f"{result.stderr}", file=sys.stderr)
        # A pattern is expanded by the script, as Windows cmd passes it on as is.
        (Path(tmp) / "g").mkdir()
        (Path(tmp) / "g" / "ok.yml").write_text(f"on: push\njobs:\n  a:\n    steps:\n      - uses: {PINNED}\n")
        (Path(tmp) / "g" / "bad.yml").write_text("on: push\njobs:\n  a:\n    steps:\n      - uses: actions/cache@v6\n")
        for pattern, expected in ((f"{tmp}/g/ok*.yml", 0), (f"{tmp}/g/*.yml", 1), (f"{tmp}/g/none*.yml", 1)):
            result = subprocess.run([sys.executable, str(SCRIPT), pattern], capture_output=True, text=True)
            if (result.returncode != 0) != bool(expected):
                failures += 1
                print(f"check-action-pins test: glob {pattern}: exit {result.returncode}\n{result.stderr}",
                      file=sys.stderr)
    if failures:
        sys.exit(1)
    print(f"check-action-pins test: all {len(CASES)} cases passed")


if __name__ == "__main__":
    main()
