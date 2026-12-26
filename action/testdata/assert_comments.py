#!/usr/bin/env python3
"""Check the mock GitHub state after the action ran: how many comments the
pull request has, what the marked one says, and how it was written."""

import argparse
import json
import sys


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("state")
    parser.add_argument("--issue", type=int, required=True)
    parser.add_argument("--count", type=int, required=True)
    parser.add_argument("--contains", action="append", default=[])
    parser.add_argument("--lacks", action="append", default=[])
    parser.add_argument("--posts", type=int, required=True)
    parser.add_argument("--patches", type=int, required=True)
    args = parser.parse_args()
    with open(args.state, encoding="utf-8") as handle:
        state = json.load(handle)
    comments = [c for c in state["comments"] if c["issue"] == args.issue]
    posts = sum(1 for r in state["requests"] if r["method"] == "POST")
    patches = sum(1 for r in state["requests"] if r["method"] == "PATCH")
    problems = []
    if len(comments) != args.count:
        problems.append(f"{len(comments)} comments, want {args.count}")
    if posts != args.posts or patches != args.patches:
        problems.append(f"{posts} POST and {patches} PATCH requests, want {args.posts} and {args.patches}")
    body = comments[0]["body"] if comments else ""
    problems += [f"comment lacks {text!r}" for text in args.contains if text not in body]
    problems += [f"comment still has {text!r}" for text in args.lacks if text in body]
    if problems:
        print("\n".join(problems), file=sys.stderr)
        print(json.dumps(state, indent=2), file=sys.stderr)
        sys.exit(1)
    print(f"ok: {len(comments)} comment, {posts} POST, {patches} PATCH")


if __name__ == "__main__":
    main()
