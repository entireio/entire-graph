"""Audit top-level test coverage; never equate a Go pass with Rust coverage."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re


def suite(path):
    # A resumed run can append a passing package after a timeout. Preserve
    # every package outcome and never erase a recorded test failure on retry.
    tests, outcomes = {}, []
    active = Counter()
    with path.open() as stream:
        for line in stream:
            event = json.loads(line)
            test = event.get("Test")
            action = event["Action"]
            if not test:
                package = event.get("Package", "")
                if action == "start":
                    active[package] += 1
                elif action in ("pass", "fail", "skip"):
                    outcomes.append(action)
                    if active[package]:
                        active[package] -= 1
                elif action == "build-fail":
                    outcomes.append("fail")
            elif "/" not in test and action in ("pass", "fail", "skip", "run"):
                if tests.get(test) != "fail":
                    tests[test] = action
    if "fail" in outcomes or "fail" in tests.values():
        status = "fail"
    elif any(active.values()) or "run" in tests.values() or not outcomes:
        status = "unfinished"
    elif "skip" in outcomes:
        status = "skip"
    else:
        status = "pass"
    return tests, status, outcomes


def snapshot_result(event):
    return event.get("Started", True) and not event["Error"] and event["Records"] >= 2


def snapshot_canceled(event):
    # Older events did not distinguish an expired context from an ordinary
    # subprocess error. Never infer cancellation from a killed process alone.
    return (event.get("Started", False)
            and event.get("Cancellation") in ("context canceled", "context deadline exceeded")
            and event["Error"] == event["Cancellation"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("--list", type=Path, help="output of go test -list '^(Test|Fuzz)' ./internal/sem")
    parser.add_argument("--direct", type=Path, help="directory with direct test events and tests.jsonl")
    parser.add_argument("--parser", type=Path, help="directory with parser dispatch events and tests.jsonl")
    parser.add_argument("--both", type=Path, help="directory with combined snapshot and parser events")
    args = parser.parse_args()
    if args.both:
        if args.direct or args.parser:
            parser.error("--both replaces --parser and --direct")
        args.parser = args.direct = args.both
    go, package, outcomes = suite(args.work / "tests.jsonl")
    direct, direct_package, direct_outcomes = {}, "not-run", []
    events = defaultdict(list)
    if args.direct:
        direct, direct_package, direct_outcomes = suite(args.direct / "tests.jsonl")
        for p in (args.direct / "events").glob("direct-*.json"):
            event = json.loads(p.read_bytes())
            events[event["Test"]].append(event)
    parser_tests, parser_package, parser_outcomes = {}, "not-run", []
    parse_events = defaultdict(list)
    if args.parser:
        if args.both:
            parser_tests, parser_package, parser_outcomes = direct, direct_package, direct_outcomes
        else:
            parser_tests, parser_package, parser_outcomes = suite(args.parser / "tests.jsonl")
        for p in (args.parser / "events").glob("parse-*.json"):
            event = json.loads(p.read_bytes())
            parse_events[event["Test"]].append(event)
    names = set(go) | set(direct) | set(parser_tests) | set(parse_events)
    expected = set()
    if args.list:
        expected = {n.strip() for n in args.list.read_text().splitlines() if n.startswith(("Test", "Fuzz"))}
        if not expected:
            parser.error("--list contains no top-level tests")
        names.update(expected)
    missing = sorted(expected - go.keys())
    unfinished = sorted(test for test, status in go.items() if status == "run")
    by_test = defaultdict(list)
    unique = {}
    retries = {}
    captures = set()
    for line in (args.work / "replay.jsonl").read_text().splitlines():
        row = json.loads(line)
        captures.add(row["capture"])
        by_test[row["Test"]].append(row)
        if "key" in row:
            unique[row["key"]] = row["status"]
            if "timeout_retry" in row:
                retries[row["key"]] = row["timeout_retry"]
    names.update(set(by_test) | set(events))
    unresolved = {p.stem for p in (args.work / "fixtures").glob("*.json")} - captures
    candidates = []
    audit = {}
    for test in sorted(names):
        rows = by_test[test]
        status = Counter(row["status"] for row in rows)
        if any(row["Kind"] == "snapshot" and not row["Worktree"] and row["Profile"] == "fast" for row in rows) and test:
            candidates.append(re.escape(test))
        audit[test] = {
            "go": go.get(test,"unobserved"), "direct_go": direct.get(test,"unobserved"),
            "rust_events":events[test], "projections":status,
            "parser_go":parser_tests.get(test, "unobserved"), "parser_events":parse_events[test],
            "projection_keys":sorted(set(row["key"] for row in rows if "key" in row)),
            "capture_kinds":Counter(row["Kind"] for row in rows),
            "different_input_count":sum(row["Expected"]!=row["inputs"] for row in rows),
        }
    snapshot_tests = {k for k in names if k and any(e.get("Started", True) for e in events[k])}
    verified = {k for k in snapshot_tests if direct.get(k) == "pass" and
                all(snapshot_result(e) or snapshot_canceled(e) for e in events[k])}
    records = {k for k in verified if any(snapshot_result(e) for e in events[k])}
    cancellations = {k for k in verified if any(snapshot_canceled(e) for e in events[k])}
    summary = dict(package=package, package_outcomes=outcomes,
                   listed_tests=len(expected), missing_tests=len(missing), unfinished_tests=len(unfinished),
                   tests=Counter(r["go"] for k,r in audit.items() if k),
                   observed_captures=len(captures), pending_captures=len(unresolved),
                   unique_projections=Counter(unique.values()),
                   timeout_retries=len(retries),
                   timeout_retry_previous=Counter(r["prior"]["status"] for r in retries.values()),
                   timeout_retry_results=Counter(unique[key] for key in retries),
                   retries_still_timed_out=sum(bool(r.get("still_timed_out")) for r in retries.values()),
                   tests_with_nonempty_projection=sum(bool(r["projection_keys"]) for k,r in audit.items() if k),
                   tests_with_differences=sum(r["projections"]["different"]>0 for k,r in audit.items() if k),
                   parser_package=parser_package, parser_package_outcomes=parser_outcomes,
                   parser_exclusions=Counter(event["Excluded"] for rows in parse_events.values()
                                             for event in rows if event["Excluded"]),
                   parser_calls=sum(event["Invoked"] for rows in parse_events.values() for event in rows),
                   parser_tests_invoking_rust=sum(any(e["Invoked"] for e in parse_events[k]) for k in names if k),
                   parser_tests_passing_with_rust_results=sum(
                       any(e["Invoked"] for e in parse_events[k]) and parser_tests.get(k)=="pass" and
                       all(not e["Error"] for e in parse_events[k]) for k in names if k),
                   parser_tests_passing_without_exclusions=sum(
                       bool(parse_events[k]) and parser_tests.get(k)=="pass" and
                       all(e["Invoked"] and not e["Error"] for e in parse_events[k]) for k in names if k),
                   direct_package=direct_package, direct_package_outcomes=direct_outcomes,
                   direct_tests_invoking_rust=len(snapshot_tests),
                   direct_tests_passing_with_rust_records=len(records),
                   direct_cancellation_events=Counter(
                       e["Cancellation"] for rows in events.values() for e in rows if e.get("Cancellation")),
                   direct_verified_cancellations=Counter(
                       e["Cancellation"] for k in cancellations for e in events[k] if snapshot_canceled(e)),
                   direct_tests_passing_with_cancellation=len(cancellations),
                   direct_tests_passing_with_cancellation_only=len(cancellations - records))
    if args.both:
        parser_invoked = {k for k in names if k and any(e["Invoked"] for e in parse_events[k])}
        invoked = snapshot_tests | parser_invoked
        summary["combined_tests_invoking_rust"] = len(invoked)
        passed = {k for k in invoked if direct.get(k) == "pass"
                  and (not events[k] or k in verified)
                  and all(not e["Error"] for e in parse_events[k])}
        summary["combined_tests_passing_with_rust_results"] = len(passed & (records | parser_invoked))
        summary["combined_tests_passing_with_cancellation_only"] = len(
            passed - records - parser_invoked)
    print(json.dumps(summary,indent=2))
    report = dict(summary=summary, tests=audit, timeout_retries=retries,
                  missing_tests=missing, unfinished_tests=unfinished)
    (args.work/"coverage.json").write_text(json.dumps(report,indent=2)+"\n")
    (args.work/"fast-tests.txt").write_text(("^("+"|".join(candidates)+")$" if candidates else "^$")+"\n")
    if package!="pass" or missing or unfinished or unresolved or not unique or any(v!="equal" for v in unique.values()):
        raise SystemExit(1)
    if args.parser and (parser_package!="pass" or not summary["parser_tests_invoking_rust"]):
        raise SystemExit(1)
    if args.direct and (direct_package!="pass" or not summary["direct_tests_invoking_rust"]):
        raise SystemExit(1)


if __name__=="__main__":
    main()
