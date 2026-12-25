#!/usr/bin/env python3
"""Create or update the one pull-request comment that holds a risk summary.

The comment is found by a marker on its first line and by its author, so a
second push edits the same comment instead of adding another, and a comment
someone else wrote is never touched. Standard library only.

Environment: GITHUB_TOKEN, INPUT_API_URL, INPUT_REPOSITORY (owner/name),
INPUT_PR_NUMBER, INPUT_COMMENT_KEY, INPUT_COMMENT_AUTHOR, SUMMARY_FILE and,
optionally, GITHUB_OUTPUT (receives comment-id and comment-action).
"""

import ipaddress
import json
import os
import re
import sys
import urllib.parse
import urllib.request

# GitHub lists at most 100 comments a page. The page bound keeps the cost of
# one run finite on a pull request with an enormous discussion.
PER_PAGE = 100
MAX_PAGES = 50

# The marker and the inputs it is built from are validated so a value cannot
# end the HTML comment early or reach the URL path unencoded.
KEY_PATTERN = re.compile(r"[A-Za-z0-9._-]{1,64}")
REPOSITORY_PATTERN = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def marker(key):
    return f"<!-- entire-graph-risk-gate:{key} -->"


def check_api_url(url):
    """Allow https, or http to a loopback host only (a local test server):
    the token must never travel in clear text."""
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme == "https" and parsed.hostname:
        return url.rstrip("/")
    if parsed.scheme == "http" and parsed.hostname:
        host = parsed.hostname
        try:
            loopback = ipaddress.ip_address(host).is_loopback
        except ValueError:
            loopback = host == "localhost"
        if loopback:
            return url.rstrip("/")
    raise ValueError(f"refusing API URL {url!r}: use https")


class GitHub:
    def __init__(self, api_url, token):
        self.api_url = check_api_url(api_url)
        self.token = token

    def request(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode("utf-8")
        req = urllib.request.Request(self.api_url + path, data=data, method=method)
        req.add_header("Accept", "application/vnd.github+json")
        req.add_header("X-GitHub-Api-Version", "2022-11-28")
        req.add_header("Authorization", f"Bearer {self.token}")
        if data is not None:
            req.add_header("Content-Type", "application/json")
        with urllib.request.urlopen(req, timeout=30) as response:
            payload = response.read()
        return json.loads(payload) if payload else None


def find_comments(github, repository, number, mark, author):
    """Return every comment by author whose first line is mark, oldest first."""
    found = []
    for page in range(1, MAX_PAGES + 1):
        comments = github.request("GET", f"/repos/{repository}/issues/{number}/comments?per_page={PER_PAGE}&page={page}")
        if not isinstance(comments, list):
            raise ValueError("unexpected comment list response")
        for comment in comments:
            user = comment.get("user") or {}
            body = comment.get("body") or ""
            if user.get("login") == author and body.split("\n", 1)[0].strip() == mark:
                found.append(comment)
        if len(comments) < PER_PAGE:
            break
    return sorted(found, key=lambda comment: int(comment["id"]))


def upsert(github, repository, number, key, author, summary):
    """Write body to the oldest marked comment, creating it when there is
    none. Two runs for successive pushes can overlap, both find nothing and
    both create a comment; so after creating, the run lists again and, when
    an older marked comment exists, moves its body there and deletes its own.
    Both runs agree on the oldest, so one comment remains."""
    mark = marker(key)
    body = mark + "\n" + summary
    existing = find_comments(github, repository, number, mark, author)
    if existing:
        oldest = int(existing[0]["id"])
        github.request("PATCH", f"/repos/{repository}/issues/comments/{oldest}", {"body": body})
        return "updated", oldest
    created = int(github.request("POST", f"/repos/{repository}/issues/{number}/comments", {"body": body})["id"])
    marked = find_comments(github, repository, number, mark, author)
    if marked and int(marked[0]["id"]) < created:
        oldest = int(marked[0]["id"])
        github.request("PATCH", f"/repos/{repository}/issues/comments/{oldest}", {"body": body})
        github.request("DELETE", f"/repos/{repository}/issues/comments/{created}")
        return "updated", oldest
    return "created", created


def main():
    env = os.environ
    key = env.get("INPUT_COMMENT_KEY") or "default"
    repository = env.get("INPUT_REPOSITORY", "")
    number = env.get("INPUT_PR_NUMBER", "")
    if not KEY_PATTERN.fullmatch(key):
        raise ValueError(f"comment-key must be 1 to 64 letters, digits, '.', '_' or '-', got {key!r}")
    if not REPOSITORY_PATTERN.fullmatch(repository):
        raise ValueError(f"not an owner/name repository: {repository!r}")
    if not number.isdigit():
        raise ValueError(f"not a pull-request number: {number!r}")
    with open(env["SUMMARY_FILE"], encoding="utf-8") as handle:
        summary = handle.read()
    github = GitHub(env.get("INPUT_API_URL") or "https://api.github.com", env["GITHUB_TOKEN"])
    action, comment_id = upsert(github, repository, int(number), key, env.get("INPUT_COMMENT_AUTHOR") or "github-actions[bot]", summary)
    print(f"{action} comment {comment_id} on {repository}#{number}")
    output = env.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8") as handle:
            handle.write(f"comment-id={comment_id}\ncomment-action={action}\n")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:  # report one line; the action turns it into a warning
        print(f"entire-graph risk comment: {error}", file=sys.stderr)
        sys.exit(1)
