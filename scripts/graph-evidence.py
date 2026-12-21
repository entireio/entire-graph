#!/usr/bin/env python3
"""Prepare the Graph evidence consumed by Semantic Diff (Graph).

Run in a trusted clone with both commits available and gh and entire signed in.
Preview by default. See AGENTS.md for the order of operations.
"""

import argparse
from collections import Counter
import json
import re
import subprocess
import sys

REPO = "entireio/entire-graph"
FORMAT = "entire-graph-diff-v1"
LABEL = "Graph evidence generated locally for this revision"
LIMIT = 4096  # Entire's review context budget for the complete trail description.


def require(condition, message):
    if not condition:
        raise ValueError(message)


def run(*cmd):
    return subprocess.check_output(cmd, text=True).strip()


def markdown(intent):
    # GET separates plain paragraphs with a newline. PATCH consumes Markdown,
    # including literal markup in otherwise unformatted editor text. Its
    # parser does not support general backslash escaping. Refuse lossy edits.
    lines = intent.split("\n")
    for line in lines:
        require(line and line == line.strip() and "\r" not in line
                and not re.search(r"[*`~]|\]\(|(?<!\w)_|^(?:[#>+-]|\d+[.)]\s)", line),
                "Refusing to reinterpret Markdown or blank paragraphs in trail text.")
    return "\n\n".join(lines)


def api(path, *, intent=None, etag=None):
    # entire api --include puts HTTP headers on stderr. HTTP errors can
    # contain valid JSON and do not necessarily cause a nonzero exit.
    args = ["entire", "api", "--to", "cell", "--include", "/api/v1/" + path]
    payload = None
    if intent is not None:
        require(etag, "Missing trail ETag. Refusing an unconditional write.")
        args += ["-X", "PATCH", "-H", "If-Match: " + etag, "--input", "-"]
        payload = json.dumps({"intent": markdown(intent)})
    result = subprocess.run(args, input=payload, text=True, capture_output=True, check=True)
    response = json.loads(result.stdout)
    if not re.search(r"(?m)^HTTP/\S+ 2\d\d\b", result.stderr):
        raise ValueError(response.get("detail", "Entire request failed"))
    tag = re.search(r"(?im)^etag: (.+)$", result.stderr)
    return response, tag.group(1) if tag else None


def pull_request(number):
    pr = json.loads(run("gh", "pr", "view", str(number), "--repo", REPO, "--json",
                        "state,isDraft,isCrossRepository,headRefName,headRefOid,baseRefOid"))
    require(pr["state"] == "OPEN" and not pr["isCrossRepository"],
            "Expected an open same-repository PR.")
    return pr


def plain_text(trail):
    # Updating intent replaces the editor document. Don't flatten rich content.
    body = trail.get("intent") or ""
    doc = (trail.get("bodyDocument") or {}).get("content_json") or {}
    lines = []
    for block in doc.get("content", []):
        require(block["type"] == "paragraph" and not block.get("attrs"),
                "Refusing to rewrite rich content.")
        parts = block.get("content") or []
        require(all(p["type"] == "text" and not p.get("marks") for p in parts),
                "Refusing to rewrite formatted text.")
        lines.append("".join(p["text"] for p in parts))
    require("\n".join(lines) == body, "Trail text and document differ.")
    return body


def get_change(trail, pr, number):
    changes = trail["changes"]
    require(trail["status"] == "open" and len(changes) == 1
            and trail["repoIds"] == [changes[0]["repositoryId"]]
            and changes[0]["repository"] == "entire-graph"
            and changes[0]["branch"] == pr["headRefName"],
            "Expected one open Graph change for this branch. Do not edit shared trails.")
    change, _ = api(f"repos/{changes[0]['repositoryId']}/trails/{changes[0]['number']}")
    require(change["id"] == changes[0]["id"] and change["parent"]["id"] == trail["id"]
            and change["gh_pr_id"] == number and change["status"] == "open"
            and change["head_sha"] == pr["headRefOid"],
            "Trail does not match the current PR head. Check the numbers and sync state.")
    return change


def split_evidence(body):
    prefix, marker, old = body.partition(LABEL)
    require(FORMAT not in prefix, "Unexpected Graph evidence in the trail.")
    if not marker:
        return prefix, None
    require(not prefix or prefix.endswith("\n"), "Evidence label must start a line.")
    record = json.loads(old.strip())
    require(isinstance(record, dict) and record.get("format") == FORMAT,
            "Cannot safely replace prior evidence.")
    return prefix, record


def compact(value):
    # Keep Markdown delimiters in paths and symbols literal after JSON decoding.
    text = json.dumps(value, separators=(",", ":"))
    return re.sub(r"[*`~(]|(?<!\w)_", lambda m: f"\\u{ord(m[0]):04x}", text)


def preview(body, report):
    if body:
        markdown(body)
    prefix, previous = split_evidence(body)
    prefix = (prefix + "\n" if prefix and not prefix.endswith("\n") else prefix) + LABEL + "\n"
    files = report["files"] or []
    warnings = report.get("warnings") or []
    changes = [(f["path"], c) for f in files for c in f.get("changes") or []]
    evidence = dict(format=FORMAT, producer_version=report["producer_version"],
                    base=report["base"], head=report["head"], file_count=len(files),
                    entity_count=len(changes), changes_by_type=Counter(c["type"] for _, c in changes),
                    warnings=Counter(w["code"] for w in warnings))
    examples = [dict(path=path, name=c["name"], kind=c["kind"], type=c["type"])
                for path, c in changes if c.get("name") and
                c.get("kind") in ("type", "function", "method", "class")]
    details = dict(examples=examples[:3] if len(examples) <= 3 else examples[:2] + examples[-1:],
                   warning_paths=[w.get("file_path") for w in warnings],
                   files=[dict(path=f["path"], entities=len(f.get("changes") or [])) for f in files])
    # Drop optional fields whole. Never cut JSON or shorten the author's prose.
    budget = LIMIT - len(prefix.encode())
    for key, value in details.items():
        if len(compact({**evidence, key: value})) <= budget:
            evidence[key] = value
    require(len(compact(evidence)) <= budget, "Evidence exceeds the review context limit.")
    text = body if previous == evidence else prefix + compact(evidence)
    markdown(text)
    return text


def show_review(change, body, base, head):
    _, record = split_evidence(body)
    require(record and (record["base"], record["head"]) == (base, head),
            "Missing or stale evidence. Refresh it with --apply.")
    for agent in change["agents"]:
        if agent["agent"]["name"] != "Semantic Diff (Graph)":
            continue
        latest = agent.get("latest_run") or {}
        reading = agent.get("reading") or {}
        require(latest.get("status") == "succeeded" and latest.get("head_sha") == head
                and reading.get("run_id") == latest["id"] and reading.get("head_sha") == head,
                "No completed Semantic Diff reading for this head. Check the current run.")
        # The reading is free text. Show it next to the expected facts and
        # leave interpretation (including Git-only fallback) to the reviewer.
        print("Expected Graph evidence", compact(record))
        print("Semantic Diff rationale", reading["rationale"])
        return
    raise ValueError("Semantic Diff (Graph) is not listed for this change.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pr", type=int)
    parser.add_argument("trail", type=int, help="project trail number, not the change number")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--apply", action="store_true", help="save evidence to the linked trail")
    action.add_argument("--show-review", action="store_true", help="compare evidence and latest reading")
    parser.add_argument("--before-push", action="store_true",
                        help="use committed local HEAD ahead of the PR tip")
    args = parser.parse_args()
    if args.show_review and args.before_push:
        parser.error("--show-review reads the published PR head")
    pr = pull_request(args.pr)
    path = f"gh/entireio/trails/{args.trail}"
    trail, etag = api(path)
    change = get_change(trail, pr, args.pr)
    body = plain_text(trail)
    head = pr["headRefOid"]
    if args.before_push:
        require(not pr["isDraft"], "Push drafts first, then use --apply before marking ready.")
        head = run("git", "rev-parse", "HEAD")
        require(run("git", "merge-base", pr["headRefOid"], head) == pr["headRefOid"],
                "Local HEAD would not fast-forward this PR.")
    base = run("git", "merge-base", pr["baseRefOid"], head)
    if args.show_review:
        return show_review(change, body, base, head)
    report = json.loads(run("entire", "graph", "diff", "--repo", ".", "--base", base,
                            "--head", head, "--json"))
    require((report["base"], report["head"]) == (base, head), "Graph revision mismatch.")
    text = preview(body, report)
    if not args.apply:
        print(text)
        return
    require(pull_request(args.pr) == pr, "PR moved. Refresh the evidence.")
    if text != body:
        api(path, intent=text, etag=etag)
    saved, _ = api(path)
    require(saved["id"] == trail["id"] and plain_text(saved) == text
            and pull_request(args.pr) == pr, "Cannot verify the saved evidence. Check the trail.")
    print("Graph evidence verified for", base, head)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
