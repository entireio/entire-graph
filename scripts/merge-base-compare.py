#!/usr/bin/env python3
"""Compare the fixture-corpus records of the working tree against its merge base.

The local form of the CI job in .github/workflows/merge-base-compare.yml: it
finds the merge base of HEAD and the base branch (origin/main by default),
builds that commit and the working tree, replays the fixture corpus through
both builds in every profile, and fails when a symbol or relation the merge
base records is absent from the working tree's output and not listed in
tools/mergebasecompare/intended-removals.txt. See tools/mergebasecompare/README.md.

The merge-base build is kept under the cache directory, keyed by its commit,
and reused by later runs. Both Rust builds share the working tree's Cargo
target directory, so the second one compiles only what differs.
"""
import argparse
import os
from pathlib import Path
import shutil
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


def enclosing_repository(path):
    """Return the nearest directory at or above path holding a .git entry, or None.

    The same walk tools/mergebasecompare makes before it writes a fixture:
    a fixture inside a repository would be read as part of that repository,
    under its ignore rules, so the comparer refuses such a scratch directory.
    """
    path = Path(path).resolve()
    for d in (path, *path.parents):
        if os.path.lexists(d / ".git"):
            return d
    return None


def scratch_dir():
    """Create the comparer's scratch directory in the system temporary directory.

    The cache directory is not used: it usually sits under the home
    directory, which may itself be a Git repository. Returns None, after
    printing why, when the system temporary directory lies inside a
    repository, so the run stops before anything is built.
    """
    parent = Path(tempfile.gettempdir()).resolve()
    repo = enclosing_repository(parent)
    if repo is not None:
        print(f"merge-base-compare: the temporary directory {parent} lies inside the Git repository {repo}, "
              "where fixtures would be read as part of it; set TMPDIR to a directory outside any Git repository",
              file=sys.stderr)
        return None
    return Path(tempfile.mkdtemp(prefix="entire-graph-merge-base-compare-", dir=parent))


def build(src, dest, target_dir):
    """Build entire-graph and standalone-graph from src into dest."""
    dest.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir))
    subprocess.run([sys.executable, str(src / "scripts/graph-core.py"), "build", str(dest)], check=True, env=env)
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
        # Checked before anything is built: tools/mergebasecompare refuses too.
        print("merge-base-compare: the step that writes each corpus fixture to disk cannot create some of "
              "its file names on Windows; run the comparison on Linux or macOS (CI runs it on Linux)", file=sys.stderr)
        return 2
    work = scratch_dir()
    if work is None:
        return 2
    try:
        return compare(args, work)
    finally:
        shutil.rmtree(work, ignore_errors=True)


def compare(args, work):
    remote, _, branch = args.base_ref.partition("/")
    if not args.no_fetch and branch and remote in git("remote").split():
        subprocess.run(["git", "fetch", "--quiet", remote, branch], check=True, cwd=ROOT)
    base = git("merge-base", args.base_ref, "HEAD")
    print(f"merge base of {args.base_ref} and HEAD: {base}", file=sys.stderr)

    cache = args.cache_dir.resolve()
    target = Path(git("rev-parse", "--show-toplevel")) / "rust/graph-core/target"
    based = cache / base
    if not (based / ".built").is_file():
        shutil.rmtree(based, ignore_errors=True)
        extract(base, based / "src")
        build(based / "src", based / "bin", target)
        (based / ".built").touch()
    else:
        print(f"reusing the merge-base build in {based}", file=sys.stderr)

    cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="head-", dir=cache) as tmp:
        head = Path(tmp)
        build(ROOT, head / "bin", target)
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
            "--jobs", str(args.jobs), "--work", str(work),
        ]
        if args.summary:
            args.summary.unlink(missing_ok=True)
            command += ["--summary", str(args.summary.resolve())]
        return subprocess.run(command).returncode


if __name__ == "__main__":
    sys.exit(main())
