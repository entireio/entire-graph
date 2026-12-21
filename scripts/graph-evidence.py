#!/usr/bin/env python3
"""Print the local Graph diff for a PR. Never publish it or change the PR."""

import argparse
import json
import subprocess
import sys
from urllib.parse import quote

REPO = "entireio/entire-graph"


def run(*cmd):
    return subprocess.check_output(cmd, text=True).strip()


def revisions(number, before_push):
    pr = json.loads(run("gh", "pr", "view", str(number), "--repo", REPO, "--json",
                        "state,isCrossRepository,headRefOid,baseRefName"))
    if pr["state"] != "OPEN" or pr["isCrossRepository"]:
        raise ValueError("Expected an open same-repository PR.")
    # The PR's cached baseRefOid can lag a merge on the target branch.
    branch = quote(pr["baseRefName"], safe="")
    target = run("gh", "api", "--method", "GET", f"repos/{REPO}/branches/{branch}",
                 "--jq", ".commit.sha")
    head = pr["headRefOid"]
    if before_push:
        tip = run("git", "rev-parse", "HEAD")
        if run("git", "merge-base", head, tip) != head:
            raise ValueError("Local HEAD would not fast-forward this PR.")
        head = tip
    return run("git", "merge-base", target, head), head


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pr", type=int, help="GitHub PR number")
    parser.add_argument("--before-push", action="store_true",
                        help="compare committed local HEAD instead of the published tip")
    args = parser.parse_args()
    base, head = revisions(args.pr, args.before_push)
    output = run("entire", "graph", "diff", "--repo", ".", "--base", base,
                 "--head", head, "--json")
    report = json.loads(output)
    if (report["base"], report["head"]) != (base, head):
        raise ValueError("Graph returned a different comparison.")
    print(output)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
