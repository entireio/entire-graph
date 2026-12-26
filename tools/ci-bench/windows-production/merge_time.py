#!/usr/bin/env python3
"""Compare required-check wall time with native shadow jobs on the same PR runs."""

import argparse
from collections import Counter
from datetime import datetime
import json
import math
from statistics import median
import subprocess


WINDOWS = "test (windows-latest)"
MACOS = "test (macos-latest)"
# Only these targets have shadow jobs. Linux must finish its full sharded
# suite in both scenarios, so its aggregate stays in the required inputs.
NATIVE = {WINDOWS, MACOS}
# Shadow jobs replace only the heavy shard executions in the comparison.
# Keep Rust, every other required check, native vet and non-heavy packages.
SHADOW = {
    "native shadow (windows)", "native shadow (macos)", "rust-tests",
    f"{WINDOWS} / non-heavy packages", f"{WINDOWS} / vet",
    f"{MACOS} / non-heavy packages and vet",
}


def seconds(start, end):
    def timestamp(value):
        return datetime.fromisoformat(value.replace("Z", "+00:00"))

    return int((timestamp(end) - timestamp(start)).total_seconds())


def completion(jobs, names, start):
    missing = sorted(names - jobs.keys())
    if missing:
        return {"status": "missing", "checks": missing}
    unsuccessful = {name: jobs[name]["conclusion"] for name in sorted(names)
                    if jobs[name]["conclusion"] != "success" or not jobs[name]["completed_at"]}
    if unsuccessful:
        return {"status": "incomplete", "checks": unsuccessful}
    elapsed, last = max((seconds(start, jobs[name]["completed_at"]), name) for name in names)
    return {"status": "success", "seconds": elapsed, "last": last}


def measure(run, attempts, required):
    if run["path"] != ".github/workflows/test.yml" or run["event"] not in ("pull_request", "workflow_dispatch"):
        raise ValueError("expected a PR or manual run of test.yml")
    if not NATIVE <= required:
        raise ValueError("expected both native aggregates in the main ruleset")
    row = {"run": run["run_number"], "event": run["event"], "attempts": run["run_attempt"],
           "status": run["conclusion"] or run["status"]}
    if run["status"] != "completed" or run["conclusion"] == "cancelled":
        return row

    # A failed-jobs-only rerun does not repeat its successful siblings.
    jobs = {}
    for job in sorted(attempts, key=lambda job: job["run_attempt"]):
        name = job["name"]
        if name in jobs and jobs[name]["run_attempt"] == job["run_attempt"]:
            raise ValueError(f"ambiguous job {name} in attempt {job['run_attempt']}")
        jobs[name] = job
    start = run["created_at"]
    row["required"] = completion(jobs, required, start)
    row["shadowInputs"] = completion(jobs, (required - NATIVE) | SHADOW, start)
    row["native"] = {}
    for check in sorted(NATIVE):
        # On partial retries GitHub copies successful jobs into the new
        # attempt with a new created_at but their ORIGINAL started_at. Only
        # count actual launches, including those in earlier attempts.
        queues = []
        for job in attempts:
            if job["name"].startswith(check + " / shard ") and job["started_at"]:
                delay = seconds(job["created_at"], job["started_at"])
                if delay >= 0:
                    queues.append((delay, job["name"]))
        detail = completion(jobs, {check}, start)
        if queues:
            detail["maxQueueSeconds"], detail["slowestToStart"] = max(queues)
        row["native"][check] = detail
    return row


def summary(rows):
    # Dispatch runs are useful for debugging but have different queue conditions.
    prs = [row for row in rows if row["event"] == "pull_request"]
    # An optional failure can turn the workflow red after the merge gate passed.
    ready = [row for row in prs if row.get("required", {}).get("status") == "success"]
    paired = [row for row in ready if row["shadowInputs"]["status"] == "success"]

    def stats(sample, key):
        values = sorted(row[key]["seconds"] for row in sample)
        if not values:
            return {"count": 0}
        return {"count": len(values), "medianSeconds": median(values),
                "p95Seconds": values[math.ceil(0.95 * len(values)) - 1]}

    return {"prOutcomes": Counter(row["status"] for row in prs),
            "nonRequiredFailureRuns": [row["run"] for row in ready if row["status"] == "failure"],
            "required": stats(ready, "required"),
            "pairedRequired": stats(paired, "required"),
            "pairedShadowInputs": stats(paired, "shadowInputs")}


def api(path, *flags):
    return json.loads(subprocess.check_output(["gh", "api", "repos/{owner}/{repo}/" + path, *flags]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_ids", type=int, nargs="+", help="Actions run IDs from the run URLs")
    args = parser.parse_args()
    required = {check["context"] for rule in api("rules/branches/main")
                if rule["type"] == "required_status_checks"
                for check in rule["parameters"]["required_status_checks"]}
    rows = []
    for run_id in dict.fromkeys(args.run_ids):
        path = f"actions/runs/{run_id}"
        run = api(path)
        pages = api(path + "/jobs?filter=all&per_page=100", "--paginate", "--slurp")
        jobs = [job for page in pages for job in page["jobs"]]
        if len(jobs) != pages[0]["total_count"] or any(j["run_attempt"] > run["run_attempt"] for j in jobs):
            raise ValueError(f"job list incomplete or changed for {run_id}, retry the report")
        rows.append(measure(run, jobs, required))
    print(json.dumps({"requiredChecks": sorted(required), "runs": rows, **summary(rows)}, indent=2))


if __name__ == "__main__":
    main()
