#!/usr/bin/env python3
"""Compare the fixture-corpus records of the working tree against its merge base.

The local form of the CI job in .github/workflows/merge-base-compare.yml: it
finds the merge base of HEAD and the base branch (origin/main by default),
builds that commit and the working tree, replays the fixture corpus through
both builds in every profile, and fails when a symbol or relation the merge
base records is absent from the working tree's output and not listed in
a file of tools/mergebasecompare/intended-removals/. See tools/mergebasecompare/README.md.

The merge-base build is kept under the cache directory, keyed by its commit,
and reused by later runs. Each working tree has its own Cargo dependency cache.

Runs on Linux and macOS; see tools/mergebasecompare/README.md.
"""
import argparse
from contextlib import contextmanager
import errno
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
INTENDED = "tools/mergebasecompare/intended-removals"
# A merge base from before the directory holds one list instead.
INTENDED_SINGLE = "tools/mergebasecompare/intended-removals.txt"


def git(*args, cwd=ROOT):
    return subprocess.check_output(("git",) + args, cwd=cwd, text=True).strip()


def intended(src):
    """The intended removals of a source tree: its directory, or its single list."""
    return src / INTENDED if (src / INTENDED).is_dir() else src / INTENDED_SINGLE


def default_cache():
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(Path.home(), ".cache")
    return Path(base) / "entire-graph-merge-base-compare"


def cargo_env(directory):
    target = str(directory / "target")
    return dict(os.environ, CARGO_TARGET_DIR=target, CARGO_BUILD_TARGET_DIR=target,
                CARGO_BUILD_BUILD_DIR=str(directory / "build"))


def package_inputs(src):
    """Include local build.rs inputs as well as the Rust sources, regardless of mtime."""
    crate = src / "rust/graph-core"
    files = [
        crate / "Cargo.toml", crate / "Cargo.lock", crate / "build.rs",
        crate / "worker_memory.c", src / "internal/physicalcpu/physicalcpu.c",
    ]
    for tree in (crate / "src", src / "internal/identity/revisions",
                 src / "internal/sem/grammars", src / "internal/sem/zsh"):
        files.extend(tree.rglob("*"))
    digest = hashlib.sha256()
    for path in sorted(files):
        if path.is_file():
            digest.update(os.fsencode(path.relative_to(src)) + b"\0")
            with path.open("rb") as handle:
                content = hashlib.sha256()
                for block in iter(lambda: handle.read(1024 * 1024), b""):
                    content.update(block)
            digest.update(content.digest())
    return digest.digest()


@contextmanager
def cargo_build(src, dest, cache):
    """Give baselines fresh directories and each checkout a private, locked cache."""
    if cache is None:
        with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
            yield cargo_env(Path(tmp))
        return

    import fcntl

    key = hashlib.sha256(os.fsencode(src)).hexdigest()
    cargo = cache / "v2" / "worktrees" / key
    cargo.mkdir(parents=True, exist_ok=True)
    with (cargo / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        env = cargo_env(cargo)
        inputs = package_inputs(src)
        # Cargo can miss backdated edits. Clean just the local package when
        # its inputs change, leaving the compiled dependencies in place.
        stamp = cargo / "inputs"
        previous = stamp.read_bytes() if stamp.is_file() else None
        stamp.unlink(missing_ok=True)
        if previous != inputs and ((cargo / "target").exists() or (cargo / "build").exists()):
            subprocess.run(["cargo", "clean", "--release", "--locked", "--package", "standalone-graph",
                            "--manifest-path", "rust/graph-core/Cargo.toml"], check=True, cwd=src, env=env)
        # Hold the lock until graph-core.py has copied the binary out. On
        # failure, leave no stamp that could validate a partial build.
        yield env
        stamp.write_bytes(inputs)


def build(src, dest, *, cache=None):
    """Build entire-graph and standalone-graph from src into dest."""
    dest.mkdir(parents=True, exist_ok=True)
    with cargo_build(src, dest, cache) as env:
        subprocess.run([sys.executable, str(src / "scripts/graph-core.py"), "build", str(dest)],
                       check=True, env=env)
    subprocess.run(["go", "build", "-buildvcs=false", "-o", str(dest / "entire-graph"), "./cmd/entire-graph"],
                   check=True, cwd=src)


def extract(commit, dest):
    """Write the tree of commit into dest, without a repository."""
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryFile() as archive:
        subprocess.run(["git", "archive", "--format=tar", commit], check=True, cwd=ROOT, stdout=archive)
        archive.seek(0)
        with tarfile.open(fileobj=archive) as tar:
            tar.extractall(dest, filter="tar")


def merge_base_build(cache, commit):
    """Publish a complete source tree and binary pair in one rename."""
    # Entries directly under cache may have reused another checkout's artifacts.
    entry = cache / "v2" / commit
    if (entry / ".built").is_file():
        print(f"reusing the merge-base build in {entry}", file=sys.stderr)
        return entry

    entry.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="base-", dir=entry.parent) as tmp:
        staged = Path(tmp) / "entry"
        extract(commit, staged / "src")
        build(staged / "src", staged / "bin")
        (staged / ".built").touch()
        try:
            staged.rename(entry)
        except OSError as error:
            # A concurrent builder may have won. Never remove its directory,
            # which another comparison can already be reading.
            if error.errno not in (errno.EEXIST, errno.ENOTEMPTY) or not (entry / ".built").is_file():
                raise
    return entry


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base-ref", default="origin/main", help="branch to take the merge base with (default origin/main)")
    parser.add_argument("--no-fetch", action="store_true", help="do not fetch the base branch first")
    parser.add_argument("--cache-dir", type=Path, default=Path(os.environ.get("ENTIRE_GRAPH_COMPARE_CACHE", default_cache())),
                        help="where merge-base builds are kept")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="fixtures compared at once")
    parser.add_argument("--summary", type=Path, help="also write the Markdown summary to this file")
    args = parser.parse_args()
    if os.name == "nt":
        parser.exit(2, "mergebasecompare: the step that writes each corpus fixture to disk cannot create "
                       "some of its file names on Windows; run the comparison on Linux or macOS (CI runs it on Linux)\n")

    remote, _, branch = args.base_ref.partition("/")
    if not args.no_fetch and branch and remote in git("remote").split():
        subprocess.run(["git", "fetch", "--quiet", remote, branch], check=True, cwd=ROOT)
    base = git("merge-base", args.base_ref, "HEAD")
    print(f"merge base of {args.base_ref} and HEAD: {base}", file=sys.stderr)

    cache = args.cache_dir.resolve()
    based = merge_base_build(cache, base)
    with tempfile.TemporaryDirectory(prefix="head-", dir=cache) as tmp:
        head = Path(tmp)
        build(ROOT, head / "bin", cache=cache)
        tool = head / "mergebasecompare"
        subprocess.run(["go", "build", "-o", str(tool), "./tools/mergebasecompare"], check=True, cwd=ROOT)
        dirty = " with uncommitted changes" if git("status", "--porcelain") else ""
        command = [
            str(tool), "run",
            "--base-graph", str(based / "bin" / "entire-graph"),
            "--base-core", str(based / "bin" / "standalone-graph"),
            "--head-graph", str(head / "bin" / "entire-graph"),
            "--head-core", str(head / "bin" / "standalone-graph"),
            "--base-src", str(based / "src"), "--head-src", str(ROOT),
            "--base-label", base[:12], "--head-label", git("rev-parse", "--short=12", "HEAD") + dirty,
            "--intended-base", str(intended(based / "src")), "--intended-head", str(ROOT / INTENDED),
            "--jobs", str(args.jobs),
        ]
        if args.summary:
            args.summary.unlink(missing_ok=True)
            command += ["--summary", str(args.summary.resolve())]
        return subprocess.run(command).returncode


if __name__ == "__main__":
    sys.exit(main())
