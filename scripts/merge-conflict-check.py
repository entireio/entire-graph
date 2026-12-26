#!/usr/bin/env python3
"""Fail when a pull request cannot be merged into its base branch cleanly.

Usage: scripts/merge-conflict-check.py --base <rev> --head <rev> [--base-name NAME]

Run inside a Git repository that holds both revisions (a partial clone is
enough; Git fetches the blobs the merge needs). The merge is the one GitHub
would make for the pull request: ``git merge-tree --write-tree`` merges the
two commits in memory, writes no working tree and runs no repository code.

Exit status: 0 when the merge is clean, 1 when it conflicts, 2 when Git could
not compute the merge. On a conflict the conflicting files are named on
stdout, as GitHub Actions error annotations and, when GITHUB_STEP_SUMMARY is
set, in the job summary.

Why this check exists: GitHub does not run ``pull_request`` workflows for a
pull request that conflicts with its base branch, and nothing on the pull
request says so. This check runs from ``pull_request_target``, which does run,
so the missing test run becomes a visible failure.

Standard library only; it needs Git 2.38 or later for ``merge-tree
--write-tree``.
"""
import argparse
import html
import os
import subprocess
import sys

CLEAN, CONFLICT, ERROR = 0, 1, 2


def merge(base, head):
    """Merge head into base in memory.

    Returns (status, files, kinds, error): files lists each conflicting path
    once in Git's order, kinds maps a path to the conflict types Git reported
    for it (such as "content" or "modify/delete").
    """
    proc = subprocess.run(
        ["git", "merge-tree", "--write-tree", "--name-only", "-z", base, head],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if proc.returncode not in (CLEAN, CONFLICT):
        error = proc.stderr.decode("utf-8", "replace").strip()
        return ERROR, [], {}, error or f"git merge-tree exited {proc.returncode}"
    if proc.returncode == CLEAN:
        return CLEAN, [], {}, ""

    # -z output: <tree>NUL, then one <path>NUL per conflicting file, then an
    # empty field, then informational messages, each written as
    # <path count>NUL<path>NUL...<conflict type>NUL<message>NUL.
    fields = proc.stdout.decode("utf-8", "surrogateescape").split("\0")
    index = 1
    files = []
    while index < len(fields) and fields[index] != "":
        files.append(fields[index])
        index += 1
    index += 1
    kinds = {}
    while index < len(fields) and fields[index] != "":
        try:
            count = int(fields[index])
        except ValueError:
            break
        paths = fields[index + 1:index + 1 + count]
        kind_index = index + 1 + count
        if kind_index + 1 >= len(fields):
            break
        kind = fields[kind_index]
        if kind.startswith("CONFLICT"):
            label = kind[len("CONFLICT"):].strip().strip("()")
            for path in paths:
                kinds.setdefault(path, [])
                if label and label not in kinds[path]:
                    kinds[path].append(label)
        index = kind_index + 2
    if not files:
        return ERROR, [], {}, "git merge-tree reported a conflict but named no file"
    return CONFLICT, files, kinds, ""


def escape_data(value):
    return value.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def escape_property(value):
    return escape_data(value).replace(":", "%3A").replace(",", "%2C")


def plain(value):
    """Make untrusted text (a path from the pull request, Git's error text)
    safe for a plain stdout line.

    The runner reads any stdout line whose text, after leading whitespace,
    starts with "::" as a workflow command. Escaping CR and LF keeps a path
    with a newline on one line; every caller also prints untrusted text after
    a fixed prefix that is not whitespace, so it can never start a line.
    """
    return escape_data(value)


def describe(path, kinds):
    labels = kinds.get(path)
    return f"{path} ({', '.join(labels)})" if labels else path


def report_conflict(files, kinds, base_name):
    count = len(files)
    noun = "file conflicts" if count == 1 else "files conflict"
    headline = (
        f"This pull request cannot be merged into {base_name} cleanly: "
        f"{count} {noun}. GitHub does not start the test workflow for a pull "
        f"request that conflicts with its base branch, so no test has run on "
        f"this commit."
    )
    remedy = (
        f"Merge {base_name} into this branch, resolve the conflicts and push: "
        f"the push runs this check again and starts the test workflow. If "
        f"{base_name} changes so that the conflict disappears, re-running this "
        f"check turns it green, but the test workflow still needs a push."
    )
    print(f"::error title=Merge conflict with {escape_property(base_name)}::"
          f"{escape_data(headline + ' ' + remedy)}")
    for path in files:
        print(f"::error file={escape_property(path)},"
              f"title=Conflicts with {escape_property(base_name)}::"
              f"{escape_data(describe(path, kinds))} conflicts with {escape_data(base_name)}")
    print(headline)
    print("Conflicting files:")
    for path in files:
        print(f"  - {plain(describe(path, kinds))}")
    print(remedy)

    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8", errors="surrogateescape",
                  newline="\n") as out:
            out.write(f"### Merge conflict with {html.escape(base_name)}\n\n")
            out.write(html.escape(headline) + "\n\n")
            for path in files:
                labels = kinds.get(path)
                suffix = f" ({html.escape(', '.join(labels))})" if labels else ""
                out.write(f"- <code>{html.escape(path)}</code>{suffix}\n")
            out.write("\n" + html.escape(remedy) + "\n")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", required=True, help="base branch revision")
    parser.add_argument("--head", required=True, help="pull request head revision")
    parser.add_argument("--base-name", help="base branch name for messages")
    args = parser.parse_args(argv)
    base_name = args.base_name or args.base

    status, files, kinds, error = merge(args.base, args.head)
    if status == ERROR:
        print(f"::error title=Merge check failed::{escape_data(error)}")
        print(f"Could not merge {plain(args.head)} into {plain(base_name)}: {plain(error)}")
        return ERROR
    if status == CONFLICT:
        report_conflict(files, kinds, base_name)
        return CONFLICT
    print(f"Merges into {plain(base_name)} without conflicts: {plain(args.head)}")
    return CLEAN


def configure_output(stream):
    """Write UTF-8 with LF line endings whatever the platform's defaults are.

    A piped stdout otherwise uses the locale's code page and, on Windows,
    CRLF; ``-I`` ignores PYTHONIOENCODING and PYTHONUTF8, so the environment
    cannot fix that. A path outside the code page would then raise instead of
    being reported, and the traceback would exit 1, which reads as a conflict.
    Undecodable path bytes, kept as surrogates when Git's output was decoded,
    are written back unchanged.
    """
    stream.reconfigure(encoding="utf-8", errors="surrogateescape", newline="\n")


if __name__ == "__main__":
    configure_output(sys.stdout)
    configure_output(sys.stderr)
    sys.exit(main(sys.argv[1:]))
