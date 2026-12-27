"""Plan or run one area of the Go suite. The Go helper only parses source and data."""

from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import ExitStack
import json
import os
import shutil
import subprocess
import sys
import tempfile


def go_env():
    # Applies to discovery, the planner and test processes, even outside mise.
    return dict(os.environ, GIT_TERMINAL_PROMPT="0")


def inventory(root):
    return subprocess.check_output(
        ["go", "list", "-find", "-json=Dir,TestGoFiles,XTestGoFiles", "./..."],
        cwd=root, env=go_env(),
    )


def run_group(commands, output):
    for args in commands:
        try:
            result = subprocess.run(
                ["go", *args], env=go_env(), stdout=output, stderr=subprocess.STDOUT,
            )
        except OSError as exc:
            return f"go {' '.join(args)} could not start: {exc}"
        if result.returncode:
            return f"go {' '.join(args)} failed with exit code {result.returncode}"


def execute(commands):
    # Batches of one split package run in order. The whole-package command
    # has its own group and Go schedules those packages itself.
    groups = {}
    for args in commands:
        package = args[-1] if "-run" in args else None
        groups.setdefault(package, []).append(args)
    failures = []
    # Verbose output can be large. Keep it on disk and let only this
    # thread print completed groups, including output from failed commands.
    with ExitStack() as files, ThreadPoolExecutor() as pool:
        jobs = {}
        for group in groups.values():
            output = files.enter_context(tempfile.TemporaryFile())
            jobs[pool.submit(run_group, group, output)] = output
        for job in as_completed(jobs):
            output = jobs[job]
            output.seek(0)
            shutil.copyfileobj(output, sys.stdout.buffer)
            sys.stdout.buffer.flush()
            failure = job.result()
            if failure:
                failures.append(failure)
    if failures:
        raise SystemExit("\n".join(failures))


def main():
    if len(sys.argv) != 2:
        raise SystemExit("expected -plan or one Go test area")
    area = sys.argv[1]
    try:
        plan = subprocess.check_output(
            ["go", "run", "scripts/go-test-tiers.go", "-plan"],
            input=inventory("."), env=go_env(),
        )
    except subprocess.CalledProcessError as exc:
        raise SystemExit(exc.returncode) from exc
    if area == "-plan":
        sys.stdout.buffer.write(plan)
        return
    commands = json.loads(plan).get(area)
    if not commands:
        raise SystemExit(f"no runnable Go tests for {area}")
    execute(commands)


if __name__ == "__main__":
    main()
