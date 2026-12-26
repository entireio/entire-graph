#!/usr/bin/env python3
"""Run Entire Brain's tests that drive a real Graph provider against one build.

Usage: scripts/brain-seam.py --brain <Entire Brain checkout> --graph <entire-graph binary>
                             [--summary <markdown file>]

The Graph binary must be an absolute path with its native companion
(standalone-graph) beside it, as `mise run build` leaves them. The script builds
Brain from the checkout, puts an `entire` command on PATH that forwards
`entire graph ...` to the binary under test, and runs:

- ./tools/integration with BRAIN_INTEGRATION_REQUIRED=1: Brain indexes,
  inspects and briefs from a real Graph snapshot, and both products write the
  shared agent guide;
- the live tests in ./internal/cli: entity-index backfill and history through
  `graph version`, `graph capabilities` and `graph diff`, and the repository key
  of the stream header;
- the parser identity Brain records: the built Brain indexes a fixture
  repository, and the identity_revision it stores from the stream header
  (manifest.json, sources.semantic) and from `graph version --json`
  (entities/index.json) must both be present, non-empty and equal. Brain reads a
  missing identity_revision as the legacy revision, so its own tests pass when
  the field is renamed; this stage is what fails then.

Brain's live tests skip when they find no provider, so a skip here fails the
run, as does a failure or a named test that did not run. Every package names
the tests it relies on (INTEGRATION_TESTS, LIVE_TESTS), so a Brain test renamed
or removed fails the run instead of passing.
TestRealProductsPreserveSharedAgentInstructions compares the agent-guide text the
two products write, not provider output; it runs and is reported but does not
fail the run (NOT_GATING). The summary names the
Brain commit, the run time and each test's result; it is written to --summary
and appended to $GITHUB_STEP_SUMMARY when that is set. Standard library only.
"""
import argparse
import json
import os
import stat
import subprocess
import sys
import tempfile
import time

INTEGRATION = "./tools/integration"
LIVE = "./internal/cli"
# The ./tools/integration test that drives a real Graph snapshot through Brain.
# The package runs whole; naming it here makes a rename or removal fail the run.
INTEGRATION_TESTS = ["TestRealGraphIndexAndBrainInspection"]
# Brain's internal/cli tests that call a real `entire graph`; every other test
# in that package uses recorded or scripted provider output.
LIVE_TESTS = ["TestLiveEntityIndexBackfillAndHistory", "TestProviderRepoKeyMatchesInstalledEntireGraph"]

NOT_GATING = {
    "TestRealProductsPreserveSharedAgentInstructions":
        "compares the agent-guide text both products write, not provider output",
}

SHIM = """#!/bin/sh
# Forwards `entire graph ...` to the Graph build under test.
if [ "$1" != graph ]; then
  echo "brain-seam: this entire command only serves the graph verb" >&2
  exit 97
fi
shift
exec "$BRAIN_SEAM_GRAPH_BINARY" "$@"
"""


def go_test(brain, package, env, extra):
    """Run one package with -json; return ({test: action}, raw output lines)."""
    cmd = ["go", "test", "-json", "-count=1", "-timeout", "20m", package] + extra
    print("+ " + " ".join(cmd), flush=True)
    proc = subprocess.run(cmd, cwd=brain, env=env, stdout=subprocess.PIPE, text=True)
    results, output = {}, []
    for line in proc.stdout.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            output.append(line)
            continue
        if event.get("Action") == "output":
            output.append(event.get("Output", "").rstrip("\n"))
        test = event.get("Test")
        if test and "/" not in test and event.get("Action") in ("pass", "fail", "skip"):
            results[test] = event["Action"]
    return proc.returncode, results, output


def find_identities(data_root):
    """Return {source: identity_revision} for the files Brain wrote."""
    found = {}
    for root, _dirs, files in os.walk(data_root):
        for name in files:
            path = os.path.join(root, name)
            if name == "manifest.json":
                key = "stream header (manifest.json sources.semantic)"
                pick = lambda d: ((d.get("sources") or {}).get("semantic") or {})
            elif name == "index.json" and os.path.basename(root) == "entities":
                key = "graph version --json (entities/index.json)"
                pick = lambda d: d
            else:
                continue
            try:
                with open(path, encoding="utf-8") as f:
                    record = pick(json.load(f))
            except (OSError, ValueError, AttributeError):
                continue
            if isinstance(record, dict) and (key not in found or record.get("identity_revision")):
                found[key] = record.get("identity_revision") or ""
    return found


def recorded_identity(brain_binary, shim_dir, graph, work):
    """Index a fixture repository with Brain; return (problems, rows)."""
    root = os.path.join(work, "identity")
    repo = os.path.join(root, "repo")
    os.makedirs(repo)
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("ENTIRE_", "GIT_", "XDG_", "BRAIN_")) and k not in ("HOME", "PATH")}
    for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"):
        env[key] = os.path.join(root, key)
    env.update({
        "PATH": shim_dir + os.pathsep + os.environ.get("PATH", ""),
        "BRAIN_SEAM_GRAPH_BINARY": graph,
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull,
        "GIT_AUTHOR_NAME": "Seam Fixture", "GIT_AUTHOR_EMAIL": "seam@example.invalid",
        "GIT_COMMITTER_NAME": "Seam Fixture", "GIT_COMMITTER_EMAIL": "seam@example.invalid",
    })

    def run(*cmd):
        print("+ " + " ".join(cmd), flush=True)
        subprocess.run(cmd, cwd=repo, env=env, check=True, timeout=300)

    def put(name, text):
        with open(os.path.join(repo, name), "w", encoding="utf-8") as f:
            f.write(text)

    run("git", "init", "-q", "-b", "main")
    put("go.mod", "module example.com/widget\n\ngo 1.27\n")
    put("widget.go", "package widget\n\nfunc RenderWidget() string { return \"cobalt\" }\n")
    run("git", "add", ".")
    run("git", "commit", "-qm", "add widget")
    put("widget.go", "package widget\n\nfunc RenderWidget(name string) string { return name }\n")
    run("git", "commit", "-qam", "take a name")
    try:
        run(brain_binary, "stop")
        run(brain_binary, "refresh", "index", repo)
        # Backfill probes `graph version --json` and diffs each commit, refusing
        # a diff whose identity_revision differs; history writes the cache that
        # records the probed revision.
        run(brain_binary, "entities", "backfill", repo)
        run(brain_binary, "entities", "history", "RenderWidget", "--json")
    finally:
        subprocess.run([brain_binary, "stop"], cwd=repo, env=env, timeout=60)
    found = find_identities(env["XDG_DATA_HOME"])
    rows, problems = [], []
    for key in ("stream header (manifest.json sources.semantic)", "graph version --json (entities/index.json)"):
        value = found.get(key)
        rows.append((key, value))
        if value is None:
            problems.append(f"Brain wrote no {key}")
        elif not value:
            problems.append(f"Brain recorded no parser identity from the {key}")
    values = {v for v in found.values() if v}
    if len(values) > 1:
        problems.append(f"Brain recorded different parser identities: {sorted(values)}")
    return problems, rows


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--brain", required=True, help="Entire Brain checkout")
    parser.add_argument("--graph", required=True, help="absolute path of the entire-graph binary")
    parser.add_argument("--summary", help="also write the markdown summary here")
    args = parser.parse_args()

    graph = args.graph
    if not os.path.isabs(graph) or not os.path.isfile(graph):
        sys.exit(f"--graph must be an absolute path to a file: {graph}")
    brain = os.path.abspath(args.brain)
    commit = subprocess.run(["git", "-C", brain, "rev-parse", "HEAD"], check=True,
                            stdout=subprocess.PIPE, text=True).stdout.strip()
    version = subprocess.run([graph, "version", "--json"], check=True,
                             stdout=subprocess.PIPE, text=True).stdout.strip()

    started = time.monotonic()
    work = tempfile.mkdtemp(prefix="brain-seam-")
    brain_binary = os.path.join(work, "entire-brain")
    print(f"+ go build -o {brain_binary} ./cmd/entire-brain", flush=True)
    subprocess.run(["go", "build", "-o", brain_binary, "./cmd/entire-brain"], cwd=brain, check=True)
    shim_dir = os.path.join(work, "bin")
    os.mkdir(shim_dir)
    shim = os.path.join(shim_dir, "entire")
    with open(shim, "w", encoding="utf-8") as f:
        f.write(SHIM)
    os.chmod(shim, os.stat(shim).st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

    env = dict(os.environ)
    env.update({
        "BRAIN_SEAM_GRAPH_BINARY": graph,
        "PATH": shim_dir + os.pathsep + env.get("PATH", ""),
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_SYSTEM": os.devnull,
    })
    integration_env = dict(env, BRAIN_INTEGRATION_REQUIRED="1",
                           BRAIN_INTEGRATION_BRAIN_BINARY=brain_binary,
                           BRAIN_INTEGRATION_GRAPH_BINARY=graph)

    rows, problems = [], []
    for package, package_env, extra, required in (
        (INTEGRATION, integration_env, [], INTEGRATION_TESTS),
        (LIVE, env, ["-run", "^(" + "|".join(LIVE_TESTS) + ")$"], LIVE_TESTS),
    ):
        code, results, output = go_test(brain, package, package_env, extra)
        for test, action in sorted(results.items()):
            reason = NOT_GATING.get(test)
            rows.append((package, test, action + (f" (not gating: {reason})" if reason else "")))
            if action != "pass" and not reason:
                problems.append(f"{package} {test}: {action}")
        for test in required:
            if test not in results:
                problems.append(f"{package} {test}: did not run")
        if not results:
            problems.append(f"{package}: no tests ran")
        if code != 0 or any(a != "pass" for a in results.values()) or not results:
            print("\n".join(output))
            if code != 0 and not any(a == "fail" for a in results.values()):
                problems.append(f"{package}: go test exited {code}")
    identity_problems, identity_rows = recorded_identity(brain_binary, shim_dir, graph, work)
    problems += identity_problems
    elapsed = time.monotonic() - started

    lines = [
        "## Entire Brain seam",
        "",
        f"- Result: {'failed' if problems else 'passed'}",
        f"- Entire Brain commit: [`{commit[:12]}`](https://github.com/entireio/entire-brain/commit/{commit}) (default branch)",
        f"- Graph build: `{version}`",
        f"- Run time: {elapsed:.0f}s (Brain build and tests)",
        "",
        "| Package | Test | Result |",
        "| --- | --- | --- |",
    ] + [f"| `{p}` | `{t}` | {a} |" for p, t, a in rows] + [
        "",
        "| identity_revision Brain recorded from | Value |",
        "| --- | --- |",
    ] + [f"| {k} | {'missing' if v is None else (f'`{v}`' if v else 'empty')} |" for k, v in identity_rows]
    if problems:
        lines += ["", "Problems:", ""] + [f"- {p}" for p in problems]
    summary = "\n".join(lines) + "\n"
    print(summary)
    for path in (args.summary, os.environ.get("GITHUB_STEP_SUMMARY")):
        if path:
            with open(path, "a", encoding="utf-8") as f:
                f.write(summary)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
