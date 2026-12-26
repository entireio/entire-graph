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
  repository, and every identity_revision it stores from the stream header
  (manifest.json, sources.semantic) and from `graph version --json`
  (entities/index.json) must equal the identity_revision the build under test
  reports from `graph version --json`. Brain reads a missing identity_revision
  as the legacy revision, so its own tests pass when the field is renamed; this
  stage is what fails then.

Brain's live tests skip when they find no provider, so a skip here fails the
run, as does a failure or a named test that did not run. Every package names
the tests it relies on (INTEGRATION_TESTS, LIVE_TESTS), so a Brain test renamed
or removed fails the run instead of passing.
TestRealProductsPreserveSharedAgentInstructions compares the agent-guide text the
two products write, not provider output; it runs and is reported but does not
fail the run (NOT_GATING).

Every command the script runs is a stage with a result line (stage, command,
exit status, and the last lines of its output when it failed). A command that
fails, times out or cannot start fails the run and is reported; it never ends
the script before the summary. The summary names the Brain commit, the run
time, each stage and each test's result; it is written to --summary and
appended to $GITHUB_STEP_SUMMARY when that is set, and the exit status is 1 when
anything failed. Standard library only; scripts/brain-seam_test.py tests it.
"""
import argparse
import json
import os
import stat
import subprocess
import sys
import tempfile
import time
import traceback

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

MANIFEST_KEY = "stream header (manifest.json sources.semantic)"
ENTITIES_KEY = "graph version --json (entities/index.json)"
IDENTITY_KEYS = (MANIFEST_KEY, ENTITIES_KEY)

# Lines of a failed command's output kept in the summary.
TAIL_LINES = 25
GO_TEST_TIMEOUT = 25 * 60  # go test has its own -timeout 20m inside this

SHIM = """#!/bin/sh
# Forwards `entire graph ...` to the Graph build under test.
if [ "$1" != graph ]; then
  echo "brain-seam: this entire command only serves the graph verb" >&2
  exit 97
fi
shift
exec "$BRAIN_SEAM_GRAPH_BINARY" "$@"
"""


def run_command(cmd, cwd, env, timeout):
    """Run cmd with stderr merged into stdout; never raise.

    Returns (status, output lines). status is the exit code, or a description
    when the command timed out or could not start.
    """
    print("+ " + " ".join(cmd), flush=True)
    try:
        proc = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True, errors="replace",
                              timeout=timeout)
    except subprocess.TimeoutExpired as e:
        out = e.output or ""
        if isinstance(out, bytes):
            out = out.decode("utf-8", "replace")
        return f"timed out after {timeout}s", out.splitlines()
    except OSError as e:
        return f"could not start: {e}", []
    return proc.returncode, proc.stdout.splitlines()


def describe(status):
    return f"exited {status}" if isinstance(status, int) else status


class Report:
    """Collects every stage's outcome, the test results and the problems."""

    def __init__(self):
        self.stages = []    # (stage, command, status, output tail)
        self.tests = []     # (package, test, result)
        self.identity = []  # (source, rendered value)
        self.problems = []
        self.commit = None
        self.version = None
        self.elapsed = None

    def stage(self, name, cmd, status, output, gating=True):
        """Record one command's outcome; a failing gating stage is a problem.

        Returns whether the command exited 0.
        """
        self.stages.append((name, " ".join(cmd), status, output[-TAIL_LINES:] if status != 0 else []))
        if status != 0 and gating:
            self.problems.append(f"{name}: `{' '.join(cmd)}` {describe(status)}")
        return status == 0


def parse_go_test(lines):
    """Parse `go test -json` lines; return ({top-level test: action}, output lines)."""
    results, output = {}, []
    for line in lines:
        try:
            event = json.loads(line)
        except ValueError:
            output.append(line)
            continue
        if not isinstance(event, dict):
            output.append(line)
            continue
        if event.get("Action") in ("output", "build-output"):
            output.append(str(event.get("Output", "")).rstrip("\n"))
        test = event.get("Test")
        if test and "/" not in test and event.get("Action") in ("pass", "fail", "skip"):
            results[test] = event["Action"]
    return results, output


def classify(package, status, results, required):
    """Turn one package's go test outcome into (rows, problems)."""
    rows, problems = [], []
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
    # A failing test explains a non-zero exit; anything else (a build failure,
    # a panic outside a test, a timeout) is reported on its own.
    if status != 0 and not any(a == "fail" for a in results.values()):
        problems.append(f"{package}: go test {describe(status)}")
    return rows, problems


def go_test(report, brain, package, env, extra, required, runner):
    """Run one package with -json and record its stage, tests and problems."""
    cmd = ["go", "test", "-json", "-count=1", "-timeout", "20m", package] + extra
    status, lines = runner(cmd, brain, env, GO_TEST_TIMEOUT)
    results, output = parse_go_test(lines)
    # classify() reports the failure with the test names; the stage line keeps
    # the command, exit status and output tail.
    report.stage(f"go test {package}", cmd, status, output, gating=False)
    rows, problems = classify(package, status, results, required)
    report.tests += rows
    report.problems += problems
    if status != 0 or problems:
        print("\n".join(output))


def find_identities(data_root):
    """Return {source: [identity_revision, ...]} for the files Brain wrote.

    Each file contributes one value; "" when the file has no identity_revision.
    """
    found = {}
    for root, dirs, files in os.walk(data_root):
        dirs.sort()
        for name in sorted(files):
            path = os.path.join(root, name)
            if name == "manifest.json":
                key = MANIFEST_KEY
                pick = lambda d: ((d.get("sources") or {}).get("semantic") or {})
            elif name == "index.json" and os.path.basename(root) == "entities":
                key = ENTITIES_KEY
                pick = lambda d: d
            else:
                continue
            try:
                with open(path, encoding="utf-8") as f:
                    record = pick(json.load(f))
            except (OSError, ValueError, AttributeError):
                record = None
            value = record.get("identity_revision") if isinstance(record, dict) else None
            found.setdefault(key, []).append(value if isinstance(value, str) else "")
    return found


def check_identities(found, expected):
    """Compare what Brain recorded with the build's identity; return (rows, problems)."""
    rows, problems = [], []
    if not expected:
        problems.append("the build under test reported no identity_revision to compare with")
    for key in IDENTITY_KEYS:
        values = found.get(key)
        if not values:
            rows.append((key, "missing"))
            problems.append(f"Brain wrote no {key}")
            continue
        rows.append((key, ", ".join(f"`{v}`" if v else "empty" for v in values)))
        for value in values:
            if not value:
                problems.append(f"Brain recorded no parser identity from the {key}")
            elif expected and value != expected:
                problems.append(f"Brain recorded identity_revision `{value}` from the {key}; "
                                f"the build under test reports `{expected}`")
    distinct = sorted({v for vs in found.values() for v in vs if v})
    if not expected and len(distinct) > 1:
        problems.append(f"Brain recorded different parser identities: {distinct}")
    return rows, problems


def recorded_identity(report, brain_binary, shim_dir, graph, work, expected, runner):
    """Index a fixture repository with Brain and check the identity it stored."""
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
        status, output = runner(list(cmd), repo, env, 300)
        if output:
            print("\n".join(output))
        return report.stage("identity fixture", list(cmd), status, output)

    def put(name, text):
        with open(os.path.join(repo, name), "w", encoding="utf-8") as f:
            f.write(text)

    def fixture():
        """Run the fixture's commands in order; stop at the first that fails."""
        put("go.mod", "module example.com/widget\n\ngo 1.27\n")
        put("widget.go", "package widget\n\nfunc RenderWidget() string { return \"cobalt\" }\n")
        if not (run("git", "init", "-q", "-b", "main") and run("git", "add", ".")
                and run("git", "commit", "-qm", "add widget")):
            return False
        put("widget.go", "package widget\n\nfunc RenderWidget(name string) string { return name }\n")
        # Backfill probes `graph version --json` and diffs each commit, refusing
        # a diff whose identity_revision differs; history writes the cache that
        # records the probed revision.
        return (run("git", "commit", "-qam", "take a name")
                and run(brain_binary, "stop")
                and run(brain_binary, "refresh", "index", repo)
                and run(brain_binary, "entities", "backfill", repo)
                and run(brain_binary, "entities", "history", "RenderWidget", "--json"))

    completed = False
    try:
        completed = fixture()
    finally:
        status, output = runner([brain_binary, "stop"], repo, env, 60)
        report.stage("identity fixture cleanup", [brain_binary, "stop"], status, output, gating=False)
    if not completed:
        report.identity = [(key, "not checked: a fixture command failed") for key in IDENTITY_KEYS]
        return
    rows, problems = check_identities(find_identities(env["XDG_DATA_HOME"]), expected)
    report.identity = rows
    report.problems += problems


def build_identity(version_output):
    """Return the identity_revision from `graph version --json` output, or None.

    The output has stderr merged in, so the last line holding a JSON object is
    the answer.
    """
    for line in reversed(version_output.splitlines()):
        try:
            data = json.loads(line)
        except ValueError:
            continue
        if isinstance(data, dict):
            value = data.get("identity_revision")
            return value if isinstance(value, str) and value else None
    return None


def seam(report, brain, graph, work, runner):
    """Run every stage, recording each outcome in report."""
    env = dict(os.environ)
    status, output = runner(["git", "-C", brain, "rev-parse", "HEAD"], None, env, 60)
    if report.stage("Brain commit", ["git", "-C", brain, "rev-parse", "HEAD"], status, output):
        report.commit = output[-1].strip() if output else None

    status, output = runner([graph, "version", "--json"], None, env, 60)
    expected = None
    if report.stage("Graph build version", [graph, "version", "--json"], status, output):
        report.version = "\n".join(output).strip()
        expected = build_identity(report.version)
        if not expected:
            report.problems.append(f"`{graph} version --json` reported no identity_revision")

    brain_binary = os.path.join(work, "entire-brain")
    build = ["go", "build", "-o", brain_binary, "./cmd/entire-brain"]
    status, output = runner(build, brain, env, 600)
    if output:
        print("\n".join(output))
    if not report.stage("Brain build", build, status, output):
        report.problems.append("Brain's tests and the identity stage did not run: the Brain build failed")
        return

    shim_dir = os.path.join(work, "bin")
    os.mkdir(shim_dir)
    shim = os.path.join(shim_dir, "entire")
    with open(shim, "w", encoding="utf-8") as f:
        f.write(SHIM)
    os.chmod(shim, os.stat(shim).st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

    env.update({
        "BRAIN_SEAM_GRAPH_BINARY": graph,
        "PATH": shim_dir + os.pathsep + env.get("PATH", ""),
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_SYSTEM": os.devnull,
    })
    integration_env = dict(env, BRAIN_INTEGRATION_REQUIRED="1",
                           BRAIN_INTEGRATION_BRAIN_BINARY=brain_binary,
                           BRAIN_INTEGRATION_GRAPH_BINARY=graph)
    go_test(report, brain, INTEGRATION, integration_env, [], INTEGRATION_TESTS, runner)
    go_test(report, brain, LIVE, env, ["-run", "^(" + "|".join(LIVE_TESTS) + ")$"], LIVE_TESTS, runner)
    recorded_identity(report, brain_binary, shim_dir, graph, work, expected, runner)


def cell(text):
    return text.replace("|", "\\|")


def render(report):
    """Return the markdown summary for report."""
    commit = report.commit
    commit_line = (f"[`{commit[:12]}`](https://github.com/entireio/entire-brain/commit/{commit}) (default branch)"
                   if commit else "unknown")
    elapsed = f"{report.elapsed:.0f}s" if report.elapsed is not None else "unknown"
    lines = [
        "## Entire Brain seam",
        "",
        f"- Result: {'failed' if report.problems else 'passed'}",
        f"- Entire Brain commit: {commit_line}",
        f"- Graph build: `{report.version}`" if report.version else "- Graph build: unknown",
        f"- Run time: {elapsed} (Brain build and tests)",
        "",
        "| Stage | Command | Exit status |",
        "| --- | --- | --- |",
    ] + [f"| {s} | `{cell(c)}` | {cell(describe(st)) if st != 0 else '0'} |" for s, c, st, _ in report.stages]
    if report.tests:
        lines += ["", "| Package | Test | Result |", "| --- | --- | --- |"]
        lines += [f"| `{p}` | `{t}` | {a} |" for p, t, a in report.tests]
    if report.identity:
        lines += ["", "| identity_revision Brain recorded from | Value |", "| --- | --- |"]
        lines += [f"| {k} | {v} |" for k, v in report.identity]
    if report.problems:
        lines += ["", "Problems:", ""] + [f"- {p}" for p in report.problems]
    for name, cmd, status, tail in report.stages:
        if status != 0 and tail:
            lines += ["", f"Last lines of {name} (`{cmd}`, {describe(status)}):", "", "````text"]
            lines += tail + ["````"]
    return "\n".join(lines) + "\n"


def main(argv=None, runner=run_command):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--brain", required=True, help="Entire Brain checkout")
    parser.add_argument("--graph", required=True, help="absolute path of the entire-graph binary")
    parser.add_argument("--summary", help="also write the markdown summary here")
    args = parser.parse_args(argv)

    report = Report()
    started = time.monotonic()
    graph = args.graph
    if not os.path.isabs(graph) or not os.path.isfile(graph):
        report.problems.append(f"--graph must be an absolute path to a file: {graph}")
    else:
        try:
            seam(report, os.path.abspath(args.brain), graph, tempfile.mkdtemp(prefix="brain-seam-"), runner)
        except Exception as e:  # the summary is written whatever happened
            traceback.print_exc()
            report.problems.append(f"brain-seam.py stopped early: {type(e).__name__}: {e}")
    report.elapsed = time.monotonic() - started

    summary = render(report)
    print(summary)
    for path in (args.summary, os.environ.get("GITHUB_STEP_SUMMARY")):
        if path:
            try:
                with open(path, "a", encoding="utf-8") as f:
                    f.write(summary)
            except OSError as e:
                print(f"brain-seam: could not write the summary to {path}: {e}", file=sys.stderr)
                return 1
    return 1 if report.problems else 0


if __name__ == "__main__":
    sys.exit(main())
