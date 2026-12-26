#!/usr/bin/env python3
"""Prove that the engine's cargo-deny policy fails on a seeded problem.

A passing `cargo deny check` is only evidence when the same policy is shown to
fail. This builds throwaway crates in a temporary directory and checks each one
against rust/graph-core/deny.toml:

- control: no dependencies, which must pass;
- advisory: smallvec 1.6.0, affected by RUSTSEC-2021-0003, which must fail;
- licence: a path dependency licensed GPL-3.0-only, which must fail.

The seeded lockfile exists only in the temporary directory, so the repository
never carries a vulnerable dependency for scanners to report. Needs cargo,
cargo-deny on PATH and network access to crates.io and the advisory database.
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
POLICY = ROOT / "rust/graph-core/deny.toml"

CASES = [
    # (name, checks, dependencies, extra path crates, expected outcome, required text)
    ("control", ["advisories", "licenses", "sources"], "", {}, True, ""),
    ("advisory", ["advisories"], 'smallvec = "=1.6.0"\n', {}, False, "RUSTSEC-2021-0003"),
    (
        "licence",
        ["licenses"],
        'seeded = { path = "seeded" }\n',
        {"seeded": "GPL-3.0-only"},
        False,
        "GPL-3.0-only",
    ),
]


def manifest(name, license_line, dependencies):
    return (
        "[package]\n"
        f'name = "{name}"\n'
        'version = "0.1.0"\n'
        'edition = "2021"\n'
        f"{license_line}"
        "\n[lib]\npath = \"lib.rs\"\n"
        f"\n[dependencies]\n{dependencies}"
    )


def write_crate(directory, name, license_line, dependencies):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "Cargo.toml").write_text(manifest(name, license_line, dependencies), encoding="utf-8")
    (directory / "lib.rs").write_text("", encoding="utf-8")


def check(root, checks):
    command = [
        "cargo", "deny", "--manifest-path", str(root / "Cargo.toml"),
        "--config", str(POLICY), "check", *checks,
    ]
    result = subprocess.run(command, capture_output=True, text=True)
    return result.returncode, result.stdout + result.stderr


def main():
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, checks, dependencies, extra, should_pass, text in CASES:
            root = Path(tmp) / name
            # The canary root is private, like the engine crate, so only the
            # seeded dependency is judged.
            write_crate(root, f"canary-{name}", "publish = false\n", dependencies)
            for crate, license in extra.items():
                write_crate(root / crate, crate, f'license = "{license}"\n', "")
            code, log = check(root, checks)
            passed = code == 0
            if passed != should_pass or (text and text not in log):
                want = "pass" if should_pass else f"fail naming {text}"
                failures.append(f"{name}: want {want}, got exit {code}\n{log}")
            else:
                print(f"{name}: {'passed' if passed else 'failed'} as required")
    if failures:
        sys.exit("cargo-deny canary broken:\n" + "\n".join(failures))


if __name__ == "__main__":
    os.chdir(ROOT)
    main()
