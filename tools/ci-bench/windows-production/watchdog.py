"""Watch one test2json launch: name a hung test, dump what ran, and stop it.

Go's own `-test.timeout` bounds a whole test binary, not one test, and on
Windows nothing outside the binary can make it print its goroutines. A shard
that hangs therefore used to sit silent until the job timeout cut it, and a
cut job keeps neither its log nor its evidence. This module reads the
test2json stream as it arrives, so it knows which tests are running and for
how long, and stops the launch itself, well before the job timeout, when:

- one test has run longer than the per-test timeout (time spent paused for
  `t.Parallel` does not count),
- no test is running and the stream has been silent that long (a hang in
  `TestMain`, in package setup, or a child process that keeps the output pipe
  open after the binary exits), or
- the shard's own budget is spent, so the dump lands before the job timeout.

When it fires it reports the overdue tests by name as a workflow error
annotation, then dumps every running test with the tail of its output and
the launch's process tree, and kills that tree. Everything the child wrote is
still stored byte for byte in the launch's own artifact file. On the console
it is printed only inside a dump, quoted, and with workflow commands
suspended.
"""

from __future__ import annotations

import collections
import json
import os
import re
import secrets
import signal
import subprocess
import sys
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, TextIO


DURATION = re.compile(r"([1-9][0-9]*)(s|m)")
TAIL_LINES = 40
POLL_SECONDS = 0.5
READER_JOIN_SECONDS = 10.0
# Reported when the watchdog stopped a launch that still exited 0, so a
# stopped launch can never read as a pass.
WATCHDOG_EXIT = 124
TERMINAL_ACTIONS = {"pass", "fail", "skip"}


def parse_duration(text: str) -> float:
    """Seconds in a `<n>s` or `<n>m` duration."""
    match = DURATION.fullmatch(text) if isinstance(text, str) else None
    if match is None:
        raise ValueError(f"invalid duration {text!r}: expected <n>s or <n>m")
    return float(int(match.group(1)) * (60 if match.group(2) == "m" else 1))


def quoted(text: str) -> str:
    """One printable ASCII line, whatever the child wrote."""
    return json.dumps(text, ensure_ascii=True)


def annotation_escape(text: str) -> str:
    return text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


@dataclass
class RunningTest:
    started_order: int
    active: float = 0.0
    resumed_at: float | None = None
    tail: collections.deque = field(default_factory=lambda: collections.deque(maxlen=TAIL_LINES))

    def seconds(self, now: float) -> float:
        # The reader thread stamps events with its own clock reads, so a stamp
        # can be a moment later than the watcher's `now`.
        return self.active + (max(0.0, now - self.resumed_at) if self.resumed_at is not None else 0.0)


class Tracker:
    """Which tests a test2json stream says are running, from the events alone."""

    def __init__(self, now: float):
        self.lock = threading.Lock()
        self.running: dict[str, RunningTest] = {}
        self.package_tail: collections.deque = collections.deque(maxlen=TAIL_LINES)
        self.last_event = now
        self.events = 0
        self.order = 0

    def feed(self, line: bytes, now: float) -> None:
        with self.lock:
            self.last_event = now
            try:
                event = json.loads(line)
            except ValueError:
                event = None
            if not isinstance(event, dict):
                self.package_tail.append(line.decode("utf-8", "replace").rstrip("\r\n"))
                return
            self.events += 1
            action = event.get("Action")
            test = event.get("Test")
            if not isinstance(test, str) or not test:
                if action == "output" and isinstance(event.get("Output"), str):
                    self.package_tail.append(event["Output"].rstrip("\r\n"))
                return
            state = self.running.get(test)
            if action == "run":
                self.order += 1
                self.running[test] = RunningTest(self.order, resumed_at=now)
            elif action == "pause" and state is not None and state.resumed_at is not None:
                state.active += now - state.resumed_at
                state.resumed_at = None
            elif action == "cont" and state is not None and state.resumed_at is None:
                state.resumed_at = now
            elif action in TERMINAL_ACTIONS:
                self.running.pop(test, None)
            elif action == "output" and state is not None and isinstance(event.get("Output"), str):
                state.tail.append(event["Output"].rstrip("\r\n"))

    def snapshot(self, now: float) -> list[dict[str, Any]]:
        """Running tests, longest-running first."""
        with self.lock:
            rows = [
                {
                    "test": name,
                    "seconds": round(state.seconds(now), 3),
                    "paused": state.resumed_at is None,
                    "outputTail": list(state.tail),
                    "_order": state.started_order,
                }
                for name, state in self.running.items()
            ]
        rows.sort(key=lambda row: (-row["seconds"], row["_order"]))
        for row in rows:
            del row["_order"]
        return rows

    def idle_seconds(self, now: float) -> float:
        with self.lock:
            return max(0.0, now - self.last_event)


@dataclass
class Trigger:
    reason: str
    tests: list[str]
    detail: str


def check(
    tracker: Tracker,
    now: float,
    test_timeout: float | None,
    deadline: float | None,
) -> Trigger | None:
    snapshot = tracker.snapshot(now)
    if test_timeout is not None:
        overdue = [row for row in snapshot if not row["paused"] and row["seconds"] > test_timeout]
        if overdue:
            # A hung subtest also holds its parents: name the deepest test first.
            overdue.sort(key=lambda row: (-row["test"].count("/"), -row["seconds"]))
            return Trigger(
                "test-timeout",
                [row["test"] for row in overdue],
                f"ran over the {test_timeout:g}s per-test timeout",
            )
        idle = tracker.idle_seconds(now)
        if not any(not row["paused"] for row in snapshot) and idle > test_timeout:
            return Trigger(
                "silent-outside-tests",
                [],
                f"no test was running and the launch wrote no test event for {idle:.0f}s",
            )
    if deadline is not None and now >= deadline:
        return Trigger(
            "shard-budget",
            [row["test"] for row in snapshot],
            "the shard budget is spent",
        )
    return None


def list_processes() -> list[dict[str, Any]]:
    """Every process on the machine: pid, parent pid, name and command line."""
    if sys.platform == "win32":
        script = (
            "Get-CimInstance Win32_Process | "
            "Select-Object ProcessId,ParentProcessId,Name,CommandLine | "
            "ConvertTo-Json -Compress"
        )
        completed = subprocess.run(
            ["powershell", "-NoProfile", "-NonInteractive", "-Command", script],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=60,
            check=False,
        )
        value = json.loads(completed.stdout.decode("utf-8", "replace") or "[]")
        if isinstance(value, dict):
            value = [value]
        return [
            {
                "pid": int(item.get("ProcessId") or 0),
                "ppid": int(item.get("ParentProcessId") or 0),
                "name": str(item.get("Name") or ""),
                "command": str(item.get("CommandLine") or ""),
            }
            for item in value
            if isinstance(item, dict)
        ]
    completed = subprocess.run(
        ["ps", "-A", "-o", "pid=", "-o", "ppid=", "-o", "args="],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=60,
        check=False,
    )
    rows = []
    for line in completed.stdout.decode("utf-8", "replace").splitlines():
        parts = line.split(None, 2)
        if len(parts) >= 2 and parts[0].isdigit() and parts[1].isdigit():
            command = parts[2] if len(parts) > 2 else ""
            rows.append(
                {
                    "pid": int(parts[0]),
                    "ppid": int(parts[1]),
                    "name": os.path.basename(command.split(" ", 1)[0]),
                    "command": command,
                }
            )
    return rows


def descendants(processes: list[dict[str, Any]], root: int) -> list[dict[str, Any]]:
    """The root and everything below it, parents before children."""
    children: dict[int, list[dict[str, Any]]] = collections.defaultdict(list)
    by_pid = {}
    for process in processes:
        by_pid[process["pid"]] = process
        if process["pid"] != process["ppid"]:
            children[process["ppid"]].append(process)
    result = []
    queue = collections.deque([by_pid.get(root, {"pid": root, "ppid": 0, "name": "", "command": ""})])
    seen = set()
    while queue:
        process = queue.popleft()
        if process["pid"] in seen:
            continue
        seen.add(process["pid"])
        result.append(process)
        queue.extend(sorted(children.get(process["pid"], []), key=lambda item: item["pid"]))
    return result


def kill_tree(tree: list[dict[str, Any]], process: subprocess.Popen) -> None:
    """Kill children before parents, then the launch itself."""
    # On Windows os.kill with SIGTERM is TerminateProcess, which cannot be ignored.
    kill_signal = signal.SIGTERM if sys.platform == "win32" else signal.SIGKILL
    for item in reversed(tree):
        if item["pid"] in (0, os.getpid()):
            continue
        try:
            os.kill(item["pid"], kill_signal)
        except OSError:
            pass
    try:
        process.kill()
    except OSError:
        pass


@dataclass
class Result:
    returncode: int
    fired: Trigger | None
    report: dict[str, Any] | None
    reader_detached: bool


def run(
    argv: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    stdout_path: Path,
    stderr_path: Path,
    label: str,
    detail: str,
    started: float,
    test_timeout: float | None,
    deadline: float | None,
    heartbeat_interval: float,
    console: TextIO | None = None,
    clock: Callable[[], float] = time.monotonic,
    poll: float = POLL_SECONDS,
    processes: Callable[[], list[dict[str, Any]]] = list_processes,
) -> Result:
    """Launch argv with its stdout watched, and stop it if a limit is crossed."""
    console = console if console is not None else sys.stderr
    tracker = Tracker(clock())
    with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
        process = subprocess.Popen(argv, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=stderr)
        assert process.stdout is not None

        def read() -> None:
            for line in iter(process.stdout.readline, b""):
                stdout.write(line)
                tracker.feed(line, clock())

        reader = threading.Thread(target=read, name="run-shard-watchdog-reader", daemon=True)
        reader.start()
        fired: Trigger | None = None
        report: dict[str, Any] | None = None
        next_beat = started + heartbeat_interval
        while reader.is_alive() or process.poll() is None:
            reader.join(poll)
            now = clock()
            if now >= next_beat:
                running = [row for row in tracker.snapshot(now) if not row["paused"]]
                longest = (
                    f" longest={quoted(running[0]['test'])} {running[0]['seconds']:.0f}s"
                    if running
                    else ""
                )
                print(
                    f"{label} heartbeat {detail} elapsed={now - started:.1f}s "
                    f"running={len(running)}{longest}",
                    file=console,
                    flush=True,
                )
                next_beat = now + heartbeat_interval
            if not reader.is_alive() and process.poll() is not None:
                break
            fired = check(tracker, now, test_timeout, deadline)
            if fired is not None:
                try:
                    listing = processes()
                except Exception as error:  # the dump must not hide the hang
                    listing = []
                    tree_error = type(error).__name__
                else:
                    tree_error = None
                tree = descendants(listing, process.pid)
                report = {
                    "reason": fired.reason,
                    "detail": fired.detail,
                    "tests": fired.tests,
                    "testTimeoutSeconds": test_timeout,
                    "elapsedSeconds": round(now - started, 3),
                    "secondsSinceLastEvent": round(tracker.idle_seconds(now), 3),
                    "testEvents": tracker.events,
                    "running": tracker.snapshot(now),
                    "packageOutputTail": list(tracker.package_tail),
                    "processes": tree,
                    "processListingError": tree_error,
                }
                print_report(console, label, detail, report)
                kill_tree(tree, process)
                break
        if fired is not None:
            try:
                process.wait(timeout=READER_JOIN_SECONDS)
            except subprocess.TimeoutExpired:
                pass
        reader.join(READER_JOIN_SECONDS)
        detached = reader.is_alive()
        returncode = process.poll()
        if returncode is None:
            returncode = WATCHDOG_EXIT
        if fired is not None and returncode == 0:
            returncode = WATCHDOG_EXIT
        if detached:
            # A process outside the tree still holds the pipe; the file stays
            # open for that thread, and the caller reads what was written so far.
            stdout.flush()
        else:
            process.stdout.close()
    return Result(returncode, fired, report, detached)


def print_report(console: TextIO, label: str, detail: str, report: dict[str, Any]) -> None:
    tests = report["tests"]
    if report["reason"] == "test-timeout":
        subject = "test " + ", ".join(quoted(test) for test in tests)
    elif tests:
        subject = "running test " + ", ".join(quoted(test) for test in tests)
    else:
        subject = "no running test"
    message = f"{label} {detail}: {subject}: {report['detail']}; stopped after {report['elapsedSeconds']:.0f}s"
    print(f"::error title=Per-test timeout::{annotation_escape(message)}", file=console, flush=True)
    token = secrets.token_hex(16)
    lines = [f"::stop-commands::{token}"]
    lines.append(
        f"{label} watchdog reason={report['reason']} elapsed={report['elapsedSeconds']:.1f}s "
        f"since-last-event={report['secondsSinceLastEvent']:.1f}s test-events={report['testEvents']}"
    )
    for row in report["running"]:
        state = " paused" if row["paused"] else ""
        lines.append(f"{label} watchdog running {quoted(row['test'])} {row['seconds']:.1f}s{state}")
        for text in row["outputTail"]:
            lines.append(f"{label} watchdog   | {quoted(text)}")
    if report["packageOutputTail"]:
        lines.append(f"{label} watchdog output outside tests:")
        for text in report["packageOutputTail"]:
            lines.append(f"{label} watchdog   | {quoted(text)}")
    if report["processListingError"]:
        lines.append(f"{label} watchdog process listing failed: {report['processListingError']}")
    for process in report["processes"]:
        lines.append(
            f"{label} watchdog process pid={process['pid']} ppid={process['ppid']} "
            f"name={quoted(process['name'])} command={quoted(process['command'])}"
        )
    lines.append(f"::{token}::")
    print("\n".join(lines), file=console, flush=True)
