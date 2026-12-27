#!/usr/bin/env python3
"""Fail when a branch cannot be merged into its base branch cleanly.

Usage:
  scripts/merge-conflict-check.py --base <rev> --head <rev> [--base-name NAME]
  scripts/merge-conflict-check.py --head <rev> --branch NAME --head-owner OWNER
      --repository OWNER/REPO --default-branch NAME [--remote NAME]

Run inside a Git repository that holds the head revision (a partial clone is
enough; Git fetches the blobs the merge needs). The merge is the one GitHub
would make for a pull request: ``git merge-tree --write-tree`` merges the two
commits in memory, writes no working tree and runs no repository code.

With ``--base`` the head is checked against that one revision. With
``--branch`` the script picks the bases itself: it asks the GitHub API (through
``gh``) for the open pull requests whose head is OWNER:BRANCH and checks the
head against the base branch of each, once per distinct base, or against the
default branch when there is none (the base a new pull request gets). Each base
is fetched from the remote as it is now; a base that cannot be fetched is
reported and the others are still checked.

Exit status: 0 when every merge is clean, 1 when one conflicts, 2 when Git or
the pull request lookup failed (an error outranks a conflict). On a conflict
the conflicting files are named on stdout, as GitHub Actions error
annotations and, when GITHUB_STEP_SUMMARY is set, in the job summary.

On a ``pull_request`` event, only ready pull requests count. If none remain,
skip the check. Merge queue pushes keep the default branch fallback.
This check can report conflicts introduced by a later base change. The
scheduled ready-conflicts workflow diagnoses heads for which GitHub
suppresses the pull request event entirely.

Standard library only; it needs Git 2.38 or later for ``merge-tree
--write-tree`` and the GitHub CLI for ``--branch``.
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
    # A path that is not valid UTF-8 keeps its undecodable bytes as readable
    # \xNN escapes, so every later write (stdout, annotations, the summary)
    # gets text it can encode.
    fields = proc.stdout.decode("utf-8", "backslashreplace").split("\0")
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
        f"This branch cannot be merged into {base_name} cleanly: "
        f"{count} {noun}. GitHub skips new pull request test runs while "
        "the conflict exists."
    )
    remedy = (
        f"Merge {base_name} into this branch and resolve the conflicts. "
        f"If the conflict was resolved on {base_name}, rerun this check. "
        "Push the resolution to a ready pull request or mark a draft ready "
        "to start the tests."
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
        with open(summary, "a", encoding="utf-8") as out:
            out.write(f"### Merge conflict with {html.escape(base_name)}\n\n")
            out.write(html.escape(headline) + "\n\n")
            for path in files:
                labels = kinds.get(path)
                suffix = f" ({html.escape(', '.join(labels))})" if labels else ""
                out.write(f"- <code>{html.escape(path)}</code>{suffix}\n")
            out.write("\n" + html.escape(remedy) + "\n")


def check(base, head, base_name):
    """Check head against one base revision and report the result."""
    status, files, kinds, error = merge(base, head)
    if status == ERROR:
        print(f"::error title=Merge check failed::{escape_data(error)}")
        print(f"Could not merge {plain(head)} into {plain(base_name)}: {plain(error)}")
        return ERROR
    if status == CONFLICT:
        report_conflict(files, kinds, base_name)
        return CONFLICT
    print(f"Merges into {plain(base_name)} without conflicts: {plain(head)}")
    return CLEAN


def open_pull_request_bases(repository, owner, branch, ready_only):
    """Return (bases, error): the distinct base branches, sorted, of the open
    pull requests whose head is owner:branch."""
    query = ".[] | select(.draft == false) | .base.ref" if ready_only else ".[].base.ref"
    proc = subprocess.run(
        ["gh", "api", "--paginate", "-X", "GET", f"repos/{repository}/pulls",
         "-f", "state=open", "-f", f"head={owner}:{branch}", "--jq", query],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if proc.returncode != 0:
        error = proc.stderr.decode("utf-8", "replace").strip()
        return None, error or f"gh api exited {proc.returncode}"
    names = proc.stdout.decode("utf-8", "backslashreplace").splitlines()
    return sorted({name for name in names if name}), ""


def check_branch(head, branch, owner, repository, default_branch, remote):
    """Check the applicable bases for this branch and return the highest status."""
    # A branch may target several bases. A draft targeting another base must
    # not fail a ready pull request, even when they share a head.
    ready_only = os.environ.get("GITHUB_EVENT_NAME") == "pull_request"
    bases, error = open_pull_request_bases(repository, owner, branch, ready_only)
    if bases is None:
        print(f"::error title=Merge check failed::Could not list the open pull "
              f"requests from {escape_data(branch)}: {escape_data(error)}")
        print(f"Could not list the open pull requests from {plain(branch)}: {plain(error)}")
        return ERROR
    if not bases and ready_only:
        print(f"No open pull request from {plain(branch)} is ready for review. Skipping.")
        return CLEAN
    if not bases:
        print(f"No pull request is open from {plain(branch)}: checking against the "
              f"default branch {plain(default_branch)}, the base a new pull request "
              f"gets. A ready pull request runs this check again against its base.")
        bases = [default_branch]
    status = CLEAN
    for index, base in enumerate(bases):
        # Fetch the base branch as it is now, so a re-run sees a conflict that
        # has since been resolved on the base branch. A fixed local ref keeps
        # the base's name out of the destination.
        ref = f"refs/remotes/merge-check/base-{index}"
        fetch = subprocess.run(
            ["git", "fetch", "--no-tags", "--filter=blob:none", remote,
             f"+refs/heads/{base}:{ref}"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        if fetch.returncode != 0:
            error = fetch.stderr.decode("utf-8", "replace").strip()
            print(f"::error title=Merge check failed::Could not fetch the base branch "
                  f"{escape_data(base)}: {escape_data(error)}")
            print(f"Could not fetch the base branch {plain(base)}: {plain(error)}")
            status = max(status, ERROR)
            continue
        status = max(status, check(ref, head, base))
    return status


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--head", required=True, help="head revision to check")
    parser.add_argument("--base", help="one base revision to check against")
    parser.add_argument("--base-name", help="base branch name for messages (with --base)")
    parser.add_argument("--branch", help="pick the bases from the open pull requests of this branch")
    parser.add_argument("--head-owner", help="owner of the repository that holds --branch")
    parser.add_argument("--repository", help="OWNER/REPO whose pull requests are listed")
    parser.add_argument("--default-branch", help="base used when no pull request is open")
    parser.add_argument("--remote", default="origin", help="remote to fetch the bases from")
    args = parser.parse_args(argv)

    if (args.base is None) == (args.branch is None):
        parser.error("give exactly one of --base and --branch")
    if args.base is not None:
        return check(args.base, args.head, args.base_name or args.base)
    for name in ("head_owner", "repository", "default_branch"):
        if not getattr(args, name):
            parser.error(f"--branch needs --{name.replace('_', '-')}")
    return check_branch(args.head, args.branch, args.head_owner, args.repository,
                        args.default_branch, args.remote)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
