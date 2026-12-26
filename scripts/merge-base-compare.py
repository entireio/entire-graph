#!/usr/bin/env python3
"""Compare the fixture-corpus records of the working tree against its merge base.

The local form of the CI job in .github/workflows/merge-base-compare.yml: it
finds the merge base of HEAD and the base branch (origin/main by default),
builds that commit and the working tree, replays the fixture corpus through
both builds in every profile, and fails when a symbol or relation the merge
base records is absent from the working tree's output and not listed in
tools/mergebasecompare/intended-removals.txt. See tools/mergebasecompare/README.md.

The merge-base build is kept under the cache directory, keyed by its commit,
and reused by later runs. Each Rust build uses fresh, private Cargo directories.

Runs on Linux and macOS; see tools/mergebasecompare/README.md.
"""
import argparse
import errno
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
INTENDED = "tools/mergebasecompare/intended-removals.txt"


def git(*args, cwd=ROOT):
    return subprocess.check_output(("git",) + args, cwd=cwd, text=True).strip()


def default_cache():
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(Path.home(), ".cache")
    return Path(base) / "entire-graph-merge-base-compare"


def build(src, dest):
    """Build entire-graph and standalone-graph from src into dest."""
    dest.mkdir(parents=True, exist_ok=True)
    # Cargo can treat older sources from a different checkout as fresh. Isolate
    # both the final artifacts and the intermediate files, even when the caller
    # has configured a separate build.build-dir.
    with tempfile.TemporaryDirectory(prefix="cargo-", dir=dest.parent) as tmp:
        target = str(Path(tmp) / "target")
        env = dict(os.environ, CARGO_TARGET_DIR=target, CARGO_BUILD_TARGET_DIR=target,
                   CARGO_BUILD_BUILD_DIR=str(Path(tmp) / "build"))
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

    remote, _, branch = args.base_ref.partition("/")
    if not args.no_fetch and branch and remote in git("remote").split():
        subprocess.run(["git", "fetch", "--quiet", remote, branch], check=True, cwd=ROOT)
    base = git("merge-base", args.base_ref, "HEAD")
    print(f"merge base of {args.base_ref} and HEAD: {base}", file=sys.stderr)

    cache = args.cache_dir.resolve()
    based = merge_base_build(cache, base)
    with tempfile.TemporaryDirectory(prefix="head-", dir=cache) as tmp:
        head = Path(tmp)
        build(ROOT, head / "bin")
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
            "--intended-base", str(based / "src" / INTENDED), "--intended-head", str(ROOT / INTENDED),
            "--jobs", str(args.jobs),
        ]
        if args.summary:
            args.summary.unlink(missing_ok=True)
            command += ["--summary", str(args.summary.resolve())]
        return subprocess.run(command).returncode


if __name__ == "__main__":
    sys.exit(main())
